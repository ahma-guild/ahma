// The `@` file list's rules, with no DOM in them (SPEC R-GUI.17): where a
// typed `@` starts a file's name, what is typed of it, which files are listed
// for it, and what choosing one puts in the box. These are the terminal's
// rules (`ahma_tui` R24.17). The server finds the files and says what each is
// written as (SPEC R-GUI.14); nothing here composes a path.
//
// Nothing here changes in place: each step returns the next state, and with
// it the search to make, numbered by the caller. One search is on its way at
// a time, and an answer is taken only for that one.
const SPACE = /\s/;
/**
 * Whether the `@` just typed, now before `cursor`, starts a file's name: it
 * begins the text or follows white space. The `@` of `bob@example.com`
 * follows a letter, and is a character.
 */
export function opens(text, cursor) {
    if (cursor < 1 || text[cursor - 1] !== "@")
        return false;
    return cursor === 1 || SPACE.test(text[cursor - 2] ?? "");
}
/** Whether an edit of this kind (an `InputEvent`'s `inputType`) put text in the box that was not typed: a paste, a drop. */
export function pasted(inputType) {
    return inputType.startsWith("insertFrom");
}
/**
 * What is typed of the name whose `@` is at `start`, or null once the name is
 * over: the `@` is gone, the cursor is no longer after it, or white space
 * ended it.
 */
export function queryAt(text, cursor, start) {
    if (text[start] !== "@" || cursor <= start)
        return null;
    const typed = text.slice(start + 1, cursor);
    return SPACE.test(typed) ? null : typed;
}
/** The list, opened by an `@` at `start`: asking for the workspace's files. */
export function open(start, id) {
    const search = { id, query: "" };
    return [{ start, query: "", found: [], more: false, why: null, asked: search, active: 0 }, search];
}
/**
 * What is typed changed. One search is on its way at a time: while one is,
 * nothing is asked, and `answer` asks for what is typed when it comes. The
 * same `p` comes back when the text is what it was.
 */
export function typed(p, query, id) {
    if (query === p.query)
        return [p, null];
    const next = { ...p, query, active: 0 };
    if (p.asked !== null)
        return [next, null];
    const search = { id, query };
    return [{ ...next, asked: search }, search];
}
/**
 * The files to list: those last found whose path has what is typed now,
 * whatever its case (the worker's own rule). A row shown always matches the
 * text, also while a newer answer is on its way.
 */
export function rows(p) {
    const needle = p.query.toLowerCase();
    return p.found.filter((file) => file.path.toLowerCase().includes(needle));
}
export const SEARCHING = "Searching…";
export const NO_MATCH = "No file matches.";
export const MORE = "More files match. Type more of the name.";
/**
 * What the list says under its rows, or in place of them: that it is
 * searching, the server's words for why not, that nothing matches, or that
 * more matched than are listed. Null when the rows are the whole answer.
 */
export function note(p) {
    if (rows(p).length > 0)
        return p.more ? MORE : null;
    if (p.asked !== null)
        return SEARCHING;
    return p.why ?? NO_MATCH;
}
/**
 * Take the answer to search `id`, if it is the one on its way; the same `p`
 * comes back when it is not. When what is typed has changed since it was
 * asked, the search for what is typed now is returned, numbered `next`.
 */
export function answer(p, id, result, next) {
    if (p.asked === null || p.asked.id !== id)
        return [p, null];
    const kept = rows(p)[p.active]?.path;
    let q = result.ok
        ? { ...p, found: result.value.files, more: result.value.truncated, why: null, asked: null }
        : { ...p, found: [], more: false, why: result.why, asked: null };
    // The list changed under the highlight: keep it on the same file.
    q = { ...q, active: Math.max(0, rows(q).findIndex((file) => file.path === kept)) };
    if (p.asked.query === p.query)
        return [q, null];
    const search = { id: next, query: p.query };
    return [{ ...q, asked: search }, search];
}
const PASS = { do: "pass" };
/**
 * The list's keys, as the `/` menu's: arrows move and wrap, Esc closes, Enter
 * and Tab choose the highlighted file. With nothing listed while a search is
 * on its way they wait, so Enter never sends half a name. With nothing to
 * choose they pass, so Enter sends the message as typed and Tab leaves the
 * box. Shift never chooses: Shift+Enter is a new line and Shift+Tab goes back.
 */
export function onKey(key, shift, p) {
    const list = rows(p);
    const n = list.length;
    switch (key) {
        case "Escape":
            return { do: "dismiss" };
        case "ArrowDown":
            return n === 0 ? PASS : { do: "move", active: (p.active + 1) % n };
        case "ArrowUp":
            return n === 0 ? PASS : { do: "move", active: (p.active - 1 + n) % n };
        case "Enter":
        case "Tab": {
            if (shift)
                return PASS;
            const file = list[p.active];
            if (file !== undefined)
                return { do: "choose", file };
            return p.asked !== null ? { do: "hold" } : PASS;
        }
        default:
            return PASS;
    }
}
/** What the server says the file is written as, and one space after it unless white space already follows. */
export function replacement(text, start, cursor, file) {
    return { from: start, to: cursor, insert: SPACE.test(text[cursor] ?? "") ? file.written : `${file.written} ` };
}
function isRecord(value) {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}
function asFile(value) {
    if (!isRecord(value))
        return null;
    const { path, written, size } = value;
    if (typeof path !== "string" || typeof written !== "string" || typeof size !== "string")
        return null;
    if (path === "" || written === "")
        return null;
    return { path, written, size };
}
/** The files found, if the server's answer is that. */
export function asFound(value) {
    if (!isRecord(value) || !Array.isArray(value["files"]) || typeof value["truncated"] !== "boolean")
        return null;
    const files = [];
    for (const raw of value["files"]) {
        const file = asFile(raw);
        if (file === null)
            return null;
        files.push(file);
    }
    return { files, truncated: value["truncated"] };
}
