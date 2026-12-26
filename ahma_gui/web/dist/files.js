// The Files panel's rules, apart from the DOM (SPEC R-GUI.15): where it is,
// what it last asked for, and which answers still count. Every name shown is
// the server's cleaned label; the name as it is only goes back to the server.
//
// Nothing here changes in place: each step returns the next state, and with
// it the request to make, numbered by the caller. An answer is taken only for
// the newest request of its kind, so a slow one for a folder that was left,
// or a document that was closed, changes nothing.
const LOADING = { is: "loading" };
const pathOf = (trail) => trail.map((s) => s.name);
function toFolder(trail, id) {
    return [
        { trail, folder: LOADING, doc: null, folderAsk: id, docAsk: null },
        { id, want: "folder", path: pathOf(trail) },
    ];
}
/** The panel, opened: at the workspace, asking for it. */
export function start(id) {
    return toFolder([], id);
}
/** Choose an entry of the folder shown: walk into a folder, or open a file over it. */
export function enter(f, entry, id) {
    const step = { name: entry.name, label: entry.label };
    if (entry.is_dir)
        return toFolder([...f.trail, step], id);
    return [
        { ...f, doc: { label: entry.label, body: LOADING }, docAsk: id },
        { id, want: "document", path: [...pathOf(f.trail), entry.name] },
    ];
}
/** Go to a folder on the way here, `depth` folders down from the workspace. */
export function go(f, depth, id) {
    return toFolder(f.trail.slice(0, Math.max(0, depth)), id);
}
/**
 * Ask for the folder shown again. What is listed stays until the answer
 * comes, and a document that is open stays open.
 */
export function refresh(f, id) {
    return [
        { ...f, folderAsk: id },
        { id, want: "folder", path: pathOf(f.trail) },
    ];
}
/** Close the document; the folder it was opened from is as it was. */
export function backToFolder(f) {
    return f.doc === null ? f : { ...f, doc: null, docAsk: null };
}
function bodyOf(result) {
    return result.ok ? { is: "ready", value: result.value } : { is: "failed", why: result.why };
}
/**
 * Take the answer to `ask`, if it is still waited for. The same `f` comes
 * back when it is not. The caller pairs a folder's request with a folder's
 * answer and a document's with a document's.
 */
export function answer(f, ask, result) {
    if (ask.want === "folder") {
        if (f.folderAsk !== ask.id)
            return f;
        return { ...f, folder: bodyOf(result), folderAsk: null };
    }
    if (f.docAsk !== ask.id || f.doc === null)
        return f;
    return { ...f, doc: { ...f.doc, body: bodyOf(result) }, docAsk: null };
}
/** The way here: the workspace, then each folder walked into. */
export function crumbs(trail) {
    return [{ label: "Workspace", depth: 0 }, ...trail.map((s, i) => ({ label: s.label, depth: i + 1 }))];
}
/** How much of the folder is listed, of which `shown` are left by the filter. */
export function countLine(folder, shown) {
    const total = folder.entries.length;
    if (total === 0)
        return "This folder is empty.";
    const more = folder.truncated ? " This folder has more." : "";
    const items = total === 1 ? "item" : "items";
    if (shown === total)
        return folder.truncated ? `The first ${total} ${items}.${more}` : `${total} ${items}`;
    return folder.truncated ? `${shown} of the first ${total} ${items}.${more}` : `${shown} of ${total} ${items}`;
}
/**
 * The entries left by what is typed in the filter: those whose shown name has
 * the text, whatever its case. With nothing typed the same array comes back.
 */
export function matchingEntries(entries, typed) {
    const needle = typed.trim().toLowerCase();
    if (needle === "")
        return entries;
    return entries.filter((e) => e.label.toLowerCase().includes(needle));
}
function isRecord(value) {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}
function asEntry(value) {
    if (!isRecord(value))
        return null;
    const { name, label, is_dir, size } = value;
    if (typeof name !== "string" || typeof label !== "string" || typeof is_dir !== "boolean")
        return null;
    if (size !== null && typeof size !== "string")
        return null;
    return { name, label, is_dir, size };
}
/** A folder, if the server's answer is one. */
export function asFolder(value) {
    if (!isRecord(value) || !Array.isArray(value["entries"]) || typeof value["truncated"] !== "boolean")
        return null;
    const entries = [];
    for (const raw of value["entries"]) {
        const entry = asEntry(raw);
        if (entry === null)
            return null;
        entries.push(entry);
    }
    return { entries, truncated: value["truncated"] };
}
/**
 * A document, if the server's answer is one. Its blocks are drawn as a
 * reply's are (`md.ts`), which makes text nodes of whatever they hold.
 */
export function asDocument(value) {
    if (!isRecord(value))
        return null;
    if (value["kind"] === "text" && typeof value["text"] === "string")
        return { kind: "text", text: value["text"] };
    if (value["kind"] === "markdown" && Array.isArray(value["blocks"]))
        return { kind: "markdown", blocks: value["blocks"] };
    return null;
}
