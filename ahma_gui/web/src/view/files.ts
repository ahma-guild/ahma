// The workspace's files (SPEC R-GUI.15): a folder's entries, and one document
// read in place of them. A view only: nothing here changes a file. What is
// listed and read comes from the session's worker through the server (SPEC
// R-GUI.14), asked for when the panel is first opened and not before. Where
// this tab is, and what it has open, are this tab's and are gone on a reload.
//
// Every name drawn is the server's cleaned label, as a text node. A document
// is the block tree a reply is, or plain text; none of it becomes markup.

import { ApiError, listFolder, readDocument } from "../api.ts";
import { el, reconcile, setHidden, setText } from "../dom.ts";
import type { Keyed } from "../dom.ts";
import { answer, backToFolder, countLine, crumbs, enter, go, matchingEntries, refresh, start } from "../files.ts";
import type { Ask, Body, Files, Result } from "../files.ts";
import { renderBlocks } from "../md.ts";
import type { FileDocument, FileEntry, Folder } from "../wire.ts";

interface Panel {
  readonly toggle: HTMLElement;
  readonly summary: HTMLElement;
  readonly body: HTMLElement;
  readonly crumbs: HTMLElement;
  readonly browse: HTMLElement;
  readonly filter: HTMLInputElement;
  readonly again: HTMLButtonElement;
  readonly note: HTMLElement;
  readonly list: HTMLElement;
  readonly reader: HTMLElement;
  readonly title: HTMLElement;
  readonly page: HTMLElement;
  readonly rows: Map<string, Keyed<FileEntry>>;
  /** Null until the panel is first opened: nothing is asked for before that. */
  files: Files | null;
  open: boolean;
  /** The document body the reader last drew, so a redraw does not rebuild it. */
  drawn: Body<FileDocument> | null;
  /** The entry a document was opened from, to give the keyboard back to. */
  cameFrom: string | null;
  /** The keyboard waits for the folder that is on its way. */
  focusList: boolean;
  asked: number;
  stopped: boolean;
}

const LOADING = "Loading…";
const entryKey = (e: FileEntry): string => `${e.is_dir ? "d" : "f"}:${e.name}`;

async function fetched(ask: Ask): Promise<Result<Folder> | Result<FileDocument>> {
  try {
    if (ask.want === "folder") return { ok: true, value: await listFolder(ask.path) };
    return { ok: true, value: await readDocument(ask.path) };
  } catch (err) {
    // The server's own words: what is not shown, and why.
    return { ok: false, why: err instanceof ApiError ? err.message : "Something went wrong reading that." };
  }
}

/** Show the next state, make its request, and take the answer if it still counts. */
function run(p: Panel, [files, ask]: [Files, Ask]): void {
  p.files = files;
  draw(p);
  void fetched(ask).then((result) => {
    if (p.stopped || p.files === null) return;
    const next = answer(p.files, ask, result);
    if (next === p.files) return;
    p.files = next;
    draw(p);
  });
}

const nextId = (p: Panel): number => ++p.asked;

function choose(p: Panel, entry: FileEntry): void {
  if (p.files === null) return;
  if (entry.is_dir) p.filter.value = "";
  else p.cameFrom = entryKey(entry);
  run(p, enter(p.files, entry, nextId(p)));
}

function goTo(p: Panel, depth: number): void {
  if (p.files === null) return;
  p.filter.value = "";
  run(p, go(p.files, depth, nextId(p)));
}

function closeDocument(p: Panel): void {
  if (p.files === null || p.files.doc === null) return;
  p.files = backToFolder(p.files);
  draw(p);
}

function createRow(first: FileEntry, p: Panel): Keyed<FileEntry> {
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

function drawCrumbs(p: Panel, files: Files): void {
  const all = crumbs(files.trail);
  const nodes: Node[] = [];
  all.forEach((crumb, i) => {
    if (i > 0) nodes.push(el("span", { class: "crumb-sep", "aria-hidden": "true" }, "/"));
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

function drawFolder(p: Panel, files: Files): void {
  const folder = files.folder;
  const entries = folder.is === "ready" ? matchingEntries(folder.value.entries, p.filter.value) : [];
  reconcile(p.list, p.rows, entries, entryKey, (e) => createRow(e, p));
  setHidden(p.list, entries.length === 0);
  setHidden(p.filter, folder.is !== "ready" || folder.value.entries.length === 0);
  if (folder.is === "loading") setText(p.note, LOADING);
  else if (folder.is === "failed") setText(p.note, folder.why);
  else setText(p.note, countLine(folder.value, entries.length));
}

function drawReader(p: Panel, files: Files): void {
  const doc = files.doc;
  if (doc === null) {
    p.drawn = null;
    p.page.replaceChildren();
    return;
  }
  setText(p.title, doc.label);
  if (doc.body === p.drawn) return;
  p.drawn = doc.body;
  if (doc.body.is === "loading") p.page.replaceChildren(el("p", { class: "files-note quiet" }, LOADING));
  else if (doc.body.is === "failed") p.page.replaceChildren(el("p", { class: "files-note" }, doc.body.why));
  else if (doc.body.value.kind === "markdown") p.page.replaceChildren(el("div", { class: "md" }, ...renderBlocks(doc.body.value.blocks)));
  else p.page.replaceChildren(el("pre", { class: "file-text" }, doc.body.value.text));
  p.page.scrollTop = 0;
}

/** Where the panel is, in one line, for when it is closed. */
function place(files: Files): string {
  const way = crumbs(files.trail).map((c) => c.label);
  if (files.doc !== null) way.push(files.doc.label);
  return way.join(" / ");
}

function draw(p: Panel): void {
  const files = p.files;
  if (files === null) return;
  // A redraw replaces or hides what was clicked; the keyboard must not fall
  // off the panel.
  const held = p.body.contains(document.activeElement);
  setText(p.summary, place(files));
  drawCrumbs(p, files);
  const reading = files.doc !== null;
  setHidden(p.browse, reading);
  setHidden(p.reader, !reading);
  if (!reading) drawFolder(p, files);
  drawReader(p, files);
  if (held && lostFocus(p)) refocus(p, files);
  else if (p.focusList && files.folder.is !== "loading") {
    // The folder that was walked into has come: its first entry, unless the
    // human has moved on meanwhile.
    p.focusList = false;
    if (document.activeElement === p.again) refocus(p, files);
  }
}

/** The focused node is gone from the panel, or is in the half of it now hidden. */
function lostFocus(p: Panel): boolean {
  const at = document.activeElement;
  if (!p.body.contains(at)) return true;
  return (p.browse.hidden && p.browse.contains(at)) || (p.reader.hidden && p.reader.contains(at));
}

function refocus(p: Panel, files: Files): void {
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

function onToggle(p: Panel): void {
  p.open = !p.open;
  p.toggle.setAttribute("aria-expanded", String(p.open));
  p.body.hidden = !p.open;
  if (p.open && p.files === null) run(p, start(nextId(p)));
}

function onKeydown(p: Panel, event: KeyboardEvent): void {
  if (event.key !== "Escape" || p.files === null || p.files.doc === null) return;
  // Esc leaves the document for its folder, as it does in the terminal.
  event.preventDefault();
  event.stopPropagation();
  closeDocument(p);
}

export interface FilesView {
  destroy(): void;
}

export function mount(root: HTMLElement): FilesView {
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

  const p: Panel = { toggle, summary, body, crumbs: way, browse, filter, again, note, list, reader, title, page, rows: new Map(), files: null, open: false, drawn: null, cameFrom: null, focusList: false, asked: 0, stopped: false };
  toggle.addEventListener("click", () => onToggle(p));
  filter.addEventListener("input", () => draw(p));
  again.addEventListener("click", () => {
    if (p.files !== null) run(p, refresh(p.files, nextId(p)));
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
