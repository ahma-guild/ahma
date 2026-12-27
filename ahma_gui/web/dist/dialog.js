// The rules of a dialog that need no DOM: where the keyboard starts in one, and
// where an arrow key moves among a picker's rows, what a row's button sends, and
// what stays where it was when the rows change. view/dialog.ts draws and applies
// them.
/**
 * The row a picker's keyboard focus starts on: the one in use, else the first.
 * -1 for a dialog with nothing to choose, which starts on its text.
 */
export function startRow(dialog) {
    if (dialog.choices.length === 0)
        return -1;
    const current = dialog.choices.findIndex((choice) => choice.current);
    return current < 0 ? 0 : current;
}
/**
 * Where a key moves focus among `count` rows from row `at`, or null when the
 * key does not move it. The ends do not wrap: Home and End reach them, and an
 * arrow past one stays, so holding a key down stops at the edge of the list.
 */
export function moveRow(key, at, count) {
    if (count === 0)
        return null;
    switch (key) {
        case "ArrowDown":
            return Math.min(at + 1, count - 1);
        case "ArrowUp":
            return Math.max(at - 1, 0);
        case "Home":
            return 0;
        case "End":
            return count - 1;
        default:
            return null;
    }
}
/** What pressing a row's button sends, or null for a row that has none. */
export function rowIntent(dialog, row) {
    if (row.action === null)
        return null;
    return { type: "act_in_dialog", id: dialog.id, action: row.action.value };
}
/**
 * Names a row by its place. A row keeps its place when its button is pressed,
 * and its button's value does not: "on" becomes "off".
 */
export function rowKey(section, row) {
    return `${section}:${row}`;
}
/** The row that was looked for, by `rowKey`, or null. */
export function foundRow(dialog) {
    for (const [s, section] of (dialog?.sections ?? []).entries()) {
        const r = section.rows.findIndex((row) => row.tone === "found");
        if (r >= 0)
            return rowKey(s, r);
    }
    return null;
}
/**
 * Whether `next` is the text already on screen with something in it changed,
 * so where it is scrolled to and which button has the keyboard are kept.
 */
export function keepsPlace(shown, next) {
    return shown !== null && shown.id === next.id && shown.title === next.title && next.choices.length === 0;
}
/** Whether two dialogs are drawn the same, so one already on screen is left alone. */
export function sameDialog(a, b) {
    return a === b || JSON.stringify(a) === JSON.stringify(b);
}
