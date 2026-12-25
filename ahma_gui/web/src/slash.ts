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

/**
 * The list before anything narrows it: each command once (no other spellings),
 * under its category, the categories in the server's order. A category the
 * server did not name comes last.
 */
export function browse(items: readonly Command[], categories: readonly string[]): Command[] {
  const place = (item: Command): number => {
    const at = categories.indexOf(item.category);
    return at < 0 ? categories.length : at;
  };
  return items
    .filter((item) => !item.alias)
    .map((item, at) => ({ item, at }))
    .sort((a, b) => place(a.item) - place(b.item) || a.at - b.at)
    .map((entry) => entry.item);
}

/** The heading drawn above row `i` of a browsed list: its category, where one begins. */
export function headingAt(list: readonly Command[], i: number): string | null {
  const item = list[i];
  if (item === undefined) return null;
  return i === 0 || list[i - 1]?.category !== item.category ? item.category : null;
}

/** Whether a command cannot run as its name alone: `<…>` must be given, `[…]` and `{…}` may be left out. */
export function needsArgument(command: string): boolean {
  let depth = 0;
  for (const c of command) {
    if (c === "[" || c === "{") depth += 1;
    else if (c === "]" || c === "}") depth = Math.max(0, depth - 1);
    else if (c === "<" && depth === 0) return true;
  }
  return false;
}

/** What choosing a row of the menu the Commands button opened does. */
export type Choice = { do: "fill"; text: string } | { do: "send"; text: string } | { do: "none" };

/**
 * The button's menu does not need the box. A command that needs nothing more
 * is sent as it is. One that needs an argument is put in the box to finish,
 * when the box is empty or holds a command; a message being written is never
 * replaced, so there the bare command is sent and answered with its usage. A
 * command refused here is listed for its reason and does nothing.
 */
export function browseChoice(item: Command, text: string): Choice {
  if (item.refused !== null) return { do: "none" };
  const typed = completion(item.command);
  const boxIsFree = text === "" || (text.startsWith("/") && !text.includes("\n"));
  if (needsArgument(item.command) && boxIsFree) return { do: "fill", text: typed };
  return { do: "send", text: typed.trimEnd() };
}

/** The row the highlight starts on: the first that runs here, else the first. */
export function firstRunnable(list: readonly Command[]): number {
  const at = list.findIndex((item) => item.refused === null);
  return at < 0 ? 0 : at;
}

/** No row of the menu is highlighted. */
export const NO_ROW = -1;

/** What a key does in the menu the Commands button opened. `none`: the menu takes it and does nothing. */
export type BrowseAction =
  | { do: "move"; active: number }
  | { do: "choose"; active: number }
  | { do: "dismiss" }
  | { do: "none" }
  | { do: "pass" };

/**
 * The keys of the menu the Commands button opened, over `n` rows. A choice
 * there is sent at once (`browseChoice`), so it has to be meant. Nothing is
 * highlighted until an arrow moves (`NO_ROW`), and Enter with no row runs
 * nothing: it is still the menu's key, so it never sends the message in the
 * box either. Tab never chooses; it leaves the box, as Tab does.
 */
export function browseKey(key: string, shift: boolean, n: number, active: number): BrowseAction {
  if (n === 0) return { do: "pass" };
  switch (key) {
    case "ArrowDown":
      return { do: "move", active: active === NO_ROW ? 0 : (active + 1) % n };
    case "ArrowUp":
      return { do: "move", active: active === NO_ROW ? n - 1 : (active - 1 + n) % n };
    case "Escape":
      return { do: "dismiss" };
    case "Enter":
      if (shift) return { do: "pass" };
      return active === NO_ROW ? { do: "none" } : { do: "choose", active };
    default:
      return { do: "pass" };
  }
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
