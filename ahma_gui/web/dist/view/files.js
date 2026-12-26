// The workspace's files (SPEC R-GUI.15): a folder's entries, and one document
// read in place of them. A view only: nothing here changes a file. What is
// listed and read comes from the session's worker through the server (SPEC
// R-GUI.14), asked for when the panel is first opened and not before. Where
// this tab is, and what it has open, are this tab's and are gone on a reload.
//
// Every name drawn is the server's cleaned label, as a text node. A document
// is the block tree a reply is, or plain text; none of it becomes markup.
import { ApiError, listFolder, readDocument } from "../api.js";
import { el, reconcile, setHidden, setText } from "../dom.js";
import { answer, backToFolder, countLine, crumbs, enter, go, matchingEntries, refresh, start } from "../files.js";
import { renderBlocks } from "../md.js";
const LOADING = "Loading…";
const entryKey = (e) => `${e.is_dir ? "d" : "f"}:${e.name}`;
async function fetched(ask) {
    try {
        if (ask.want === "folder")
            return { ok: true, value: await listFolder(ask.path) };
        return { ok: true, value: await readDocument(ask.path) };
    }
    catch (err) {
        // The server's own words: what is not shown, and why.
        return { ok: false, why: err instanceof ApiError ? err.message : "Something went wrong reading that." };
    }
}
/** Show the next state, make its request, and take the answer if it still counts. */
function run(p, [files, ask]) {
    p.files = files;
    draw(p);
    void fetched(ask).then((result) => {
        if (p.stopped || p.files === null)
            return;
        const next = answer(p.files, ask, result);
        if (next === p.files)
            return;
        p.files = next;
        draw(p);
    });
}
const nextId = (p) => ++p.asked;
function choose(p, entry) {
    if (p.files === null)
        return;
    if (entry.is_dir)
        p.filter.value = "";
    else
        p.cameFrom = entryKey(entry);
    run(p, enter(p.files, entry, nextId(p)));
}
function goTo(p, depth) {
    if (p.files === null)
        return;
    p.filter.value = "";
    run(p, go(p.files, depth, nextId(p)));
}
function closeDocument(p) {
    if (p.files === null || p.files.doc === null)
        return;
    p.files = backToFolder(p.files);
    draw(p);
}
function createRow(first, p) {
    let cur = first;
    const name = el("span", { class: "file-name" });
    const size = el("span", { class: "file-size quiet" });
    const button = el("button", { type: "button", class: "file-row" }, name, size);
    button.addEventListener("click", () => choose(p, cur));
    return {
        node: el("li", {}, button),
        patch(entry) {
            cur = entry;
            button.dataset["dir"] = String(entry.is_dir);
            // A folder is told from a file by its slash, not only by its weight.
            setText(name, entry.is_dir ? `${entry.label}/` : entry.label);
            setText(size, entry.size ?? "");
        },
    };
}
function drawCrumbs(p, files) {
    const all = crumbs(files.trail);
    const nodes = [];
    all.forEach((crumb, i) => {
        if (i > 0)
            nodes.push(el("span", { class: "crumb-sep", "aria-hidden": "true" }, "/"));
        // The folder shown is where you are, not somewhere to go, unless a
        // document is open over it.
        const here = i === all.length - 1 && files.doc === null;
        if (here) {
            nodes.push(el("span", { class: "crumb crumb-here", "aria-current": "true" }, crumb.label));
            return;
        }
        const button = el("button", { type: "button", class: "crumb" }, crumb.label);
        button.addEventListener("click", () => goTo(p, crumb.depth));
        nodes.push(button);
    });
    p.crumbs.replaceChildren(...nodes);
}
function drawFolder(p, files) {
    const folder = files.folder;
    const entries = folder.is === "ready" ? matchingEntries(folder.value.entries, p.filter.value) : [];
    reconcile(p.list, p.rows, entries, entryKey, (e) => createRow(e, p));
    setHidden(p.list, entries.length === 0);
    setHidden(p.filter, folder.is !== "ready" || folder.value.entries.length === 0);
    if (folder.is === "loading")
        setText(p.note, LOADING);
    else if (folder.is === "failed")
        setText(p.note, folder.why);
    else
        setText(p.note, countLine(folder.value, entries.length));
}
function drawReader(p, files) {
    const doc = files.doc;
    if (doc === null) {
        p.drawn = null;
        p.page.replaceChildren();
        return;
    }
    setText(p.title, doc.label);
    if (doc.body === p.drawn)
        return;
    p.drawn = doc.body;
    if (doc.body.is === "loading")
        p.page.replaceChildren(el("p", { class: "files-note quiet" }, LOADING));
    else if (doc.body.is === "failed")
        p.page.replaceChildren(el("p", { class: "files-note" }, doc.body.why));
    else if (doc.body.value.kind === "markdown")
        p.page.replaceChildren(el("div", { class: "md" }, ...renderBlocks(doc.body.value.blocks)));
    else
        p.page.replaceChildren(el("pre", { class: "file-text" }, doc.body.value.text));
    p.page.scrollTop = 0;
}
/** Where the panel is, in one line, for when it is closed. */
function place(files) {
    const way = crumbs(files.trail).map((c) => c.label);
    if (files.doc !== null)
        way.push(files.doc.label);
    return way.join(" / ");
}
function draw(p) {
    const files = p.files;
    if (files === null)
        return;
    // A redraw replaces or hides what was clicked; the keyboard must not fall
    // off the panel.
    const held = p.body.contains(document.activeElement);
    setText(p.summary, place(files));
    drawCrumbs(p, files);
    const reading = files.doc !== null;
    setHidden(p.browse, reading);
    setHidden(p.reader, !reading);
    if (!reading)
        drawFolder(p, files);
    drawReader(p, files);
    if (held && lostFocus(p))
        refocus(p, files);
    else if (p.focusList && files.folder.is !== "loading") {
        // The folder that was walked into has come: its first entry, unless the
        // human has moved on meanwhile.
        p.focusList = false;
        if (document.activeElement === p.again)
            refocus(p, files);
    }
}
/** The focused node is gone from the panel, or is in the half of it now hidden. */
function lostFocus(p) {
    const at = document.activeElement;
    if (!p.body.contains(at))
        return true;
    return (p.browse.hidden && p.browse.contains(at)) || (p.reader.hidden && p.reader.contains(at));
}
function refocus(p, files) {
    if (files.doc !== null) {
        p.page.focus();
        return;
    }
    const from = p.cameFrom === null ? undefined : p.rows.get(p.cameFrom);
    p.cameFrom = null;
    const row = from?.node.querySelector("button") ?? p.list.querySelector("button");
    if (row !== null && !p.list.hidden) {
        row.focus();
        return;
    }
    p.focusList = files.folder.is === "loading";
    p.again.focus();
}
function onToggle(p) {
    p.open = !p.open;
    p.toggle.setAttribute("aria-expanded", String(p.open));
    p.body.hidden = !p.open;
    if (p.open && p.files === null)
        run(p, start(nextId(p)));
}
function onKeydown(p, event) {
    if (event.key !== "Escape" || p.files === null || p.files.doc === null)
        return;
    // Esc leaves the document for its folder, as it does in the terminal.
    event.preventDefault();
    event.stopPropagation();
    closeDocument(p);
}
export function mount(root) {
    const summary = el("span", { class: "files-summary quiet" });
    const toggle = el("button", { type: "button", class: "files-toggle", "aria-expanded": "false", "aria-controls": "files-body" }, el("span", { class: "caret", "aria-hidden": "true" }, "▸"), el("span", { class: "panel-title" }, "Files"), summary);
    const way = el("nav", { class: "files-crumbs", "aria-label": "Folder" });
    const filter = el("input", { type: "text", class: "input files-filter", placeholder: "Filter", "aria-label": "Filter this folder" });
    const again = el("button", { type: "button", class: "btn btn-small" }, "Reload");
    const note = el("p", { class: "files-note quiet", role: "status" });
    const list = el("ul", { class: "file-list" });
    const browse = el("div", { class: "files-browse" }, el("div", { class: "files-tools" }, filter, again), note, list);
    const title = el("span", { class: "file-title mono" });
    const back = el("button", { type: "button", class: "btn btn-small" }, "Back to the folder");
    // Focusable, so the arrow keys scroll a long document.
    const page = el("div", { class: "file-page", tabindex: 0, "aria-label": "Document" });
    const reader = el("div", { class: "files-reader" }, el("div", { class: "file-head" }, title, back), page);
    reader.hidden = true;
    const body = el("div", { class: "files-body", id: "files-body" }, way, browse, reader);
    body.hidden = true;
    root.appendChild(el("section", { class: "panel files", "aria-label": "Files" }, toggle, body));
    const p = { toggle, summary, body, crumbs: way, browse, filter, again, note, list, reader, title, page, rows: new Map(), files: null, open: false, drawn: null, cameFrom: null, focusList: false, asked: 0, stopped: false };
    toggle.addEventListener("click", () => onToggle(p));
    filter.addEventListener("input", () => draw(p));
    again.addEventListener("click", () => {
        if (p.files !== null)
            run(p, refresh(p.files, nextId(p)));
    });
    back.addEventListener("click", () => closeDocument(p));
    body.addEventListener("keydown", (event) => onKeydown(p, event));
    return {
        destroy() {
            // An answer still on its way has nothing to draw into.
            p.stopped = true;
        },
    };
}
