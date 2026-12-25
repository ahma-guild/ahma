// The rules of a dialog that need no DOM: where the keyboard starts in one, and
// where an arrow key moves among a picker's rows. view/dialog.ts draws and
// applies them.

import type { Dialog } from "./wire.ts";

/**
 * The row a picker's keyboard focus starts on: the one in use, else the first.
 * -1 for a dialog with nothing to choose, which starts on its text.
 */
export function startRow(dialog: Dialog): number {
  if (dialog.choices.length === 0) return -1;
  const current = dialog.choices.findIndex((choice) => choice.current);
  return current < 0 ? 0 : current;
}

/**
 * Where a key moves focus among `count` rows from row `at`, or null when the
 * key does not move it. The ends do not wrap: Home and End reach them, and an
 * arrow past one stays, so holding a key down stops at the edge of the list.
 */
export function moveRow(key: string, at: number, count: number): number | null {
  if (count === 0) return null;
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

/** Whether two dialogs are drawn the same, so one already on screen is left alone. */
export function sameDialog(a: Dialog | null, b: Dialog | null): boolean {
  return a === b || JSON.stringify(a) === JSON.stringify(b);
}
