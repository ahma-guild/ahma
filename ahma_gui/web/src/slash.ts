// The `/` menu's rules, with no DOM in them: which commands match what has been
// typed, and what choosing one puts in the box. The server owns the list and
// whether a command runs here (wire.ts `Command.refused`); this only filters it.

import type { Command } from "./wire.ts";

/** Where a command's own words end and its argument placeholders begin. */
const PLACEHOLDER = /[<[{]/;

/** The part of an advertised command that is typed as written: `/run <tool>` → `/run `. */
export function completion(command: string): string {
  const at = command.search(PLACEHOLDER);
  return at < 0 ? command : command.slice(0, at);
}

/**
 * The commands to offer for `text`. Only a single line starting with `/` is a
 * command; a command stays listed while `text` is still a beginning of it, and
 * leaves once what is typed goes past its own words, into its arguments.
 */
export function matches(items: readonly Command[], text: string): Command[] {
  if (!text.startsWith("/") || text.includes("\n")) return [];
  const typed = text.toLowerCase();
  return items.filter((item) => {
    const literal = completion(item.command).toLowerCase();
    return literal.startsWith(typed) || item.command.toLowerCase().startsWith(typed);
  });
}

/**
 * What choosing `item` puts in the box, or null when it changes nothing: the
 * command is refused here (it is listed for its reason, not to be run), or it
 * is already typed, so Enter should send.
 */
export function pick(item: Command, text: string): string | null {
  if (item.refused !== null) return null;
  const next = completion(item.command);
  return next === text ? null : next;
}

/** The row the highlight starts on: the first that runs here, else the first. */
export function firstRunnable(list: readonly Command[]): number {
  const at = list.findIndex((item) => item.refused === null);
  return at < 0 ? 0 : at;
}

/** What a key does while the menu is open. `pass`: the box handles it as usual. */
export type MenuAction =
  | { do: "move"; active: number }
  | { do: "complete"; text: string }
  | { do: "dismiss" }
  | { do: "pass" };

const PASS: MenuAction = { do: "pass" };

/**
 * The menu's keys. Arrows move and wrap; Esc closes; Enter and Tab complete the
 * highlighted command. When there is nothing to complete they pass, so Enter
 * sends a command typed in full (or one refused here, which the server then
 * answers with its reason) and Tab leaves the box. Shift never completes:
 * Shift+Enter is a new line and Shift+Tab goes back.
 */
export function onKey(key: string, shift: boolean, offered: readonly Command[], active: number, text: string): MenuAction {
  const n = offered.length;
  if (n === 0) return PASS;
  switch (key) {
    case "ArrowDown":
      return { do: "move", active: (active + 1) % n };
    case "ArrowUp":
      return { do: "move", active: (active - 1 + n) % n };
    case "Escape":
      return { do: "dismiss" };
    case "Enter":
    case "Tab": {
      const item = offered[active];
      const next = shift || item === undefined ? null : pick(item, text);
      return next === null ? PASS : { do: "complete", text: next };
    }
    default:
      return PASS;
  }
}
