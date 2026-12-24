import assert from "node:assert/strict";
import { test } from "node:test";
import { completion, firstRunnable, matches, onKey, pick } from "../src/slash.ts";
import type { Command } from "../src/wire.ts";

const cmd = (command: string, refused: string | null = null): Command => ({
  command,
  about: `about ${command}`,
  refused,
});

const ITEMS: Command[] = [
  cmd("/help"),
  cmd("/setup", "it changes settings. Run it in ahma tui."),
  cmd("/mcp list", "it only reads. Run it in ahma tui."),
  cmd("/mcp add http <url> [name]", "it changes MCP servers. Run it in ahma tui."),
  cmd("/run <tool> {json}"),
  cmd("/settings [search]", "an editor this surface does not have. Run it in ahma tui."),
  cmd("/export markdown"),
  cmd("/model"),
];

const names = (list: readonly Command[]): string[] => list.map((c) => c.command);

test("the menu opens on a slash at the start and on nothing else", () => {
  assert.deepEqual(names(matches(ITEMS, "/")), names(ITEMS));
  assert.deepEqual(matches(ITEMS, ""), []);
  assert.deepEqual(matches(ITEMS, "hello /help"), []);
  assert.deepEqual(matches(ITEMS, " /help"), [], "a message that happens to mention a command");
  assert.deepEqual(matches(ITEMS, "/help\nmore"), [], "a second line is a message, not a command");
});

test("typing narrows the list by what was typed so far", () => {
  assert.deepEqual(names(matches(ITEMS, "/m")), ["/mcp list", "/mcp add http <url> [name]", "/model"]);
  assert.deepEqual(names(matches(ITEMS, "/mcp a")), ["/mcp add http <url> [name]"]);
  assert.deepEqual(names(matches(ITEMS, "/HE")), ["/help"], "case does not matter");
  assert.deepEqual(matches(ITEMS, "/nope"), []);
});

test("the list goes away once the arguments are being typed", () => {
  assert.deepEqual(names(matches(ITEMS, "/run ")), ["/run <tool> {json}"], "still a hint for what comes next");
  assert.deepEqual(matches(ITEMS, "/run cargo {}"), [], "the command is complete; this is its argument");
  assert.deepEqual(matches(ITEMS, "/help me please"), []);
});

test("a completion is the part of a command that is typed as written", () => {
  assert.equal(completion("/help"), "/help");
  assert.equal(completion("/export markdown"), "/export markdown");
  assert.equal(completion("/run <tool> {json}"), "/run ");
  assert.equal(completion("/mcp add http <url> [name]"), "/mcp add http ");
  assert.equal(completion("/settings [search]"), "/settings ");
});

test("choosing completes a command that runs here, and never one that does not", () => {
  assert.equal(pick(cmd("/help"), "/he"), "/help");
  assert.equal(pick(cmd("/run <tool> {json}"), "/r"), "/run ");
  // Already typed in full: Enter is free to send it.
  assert.equal(pick(cmd("/help"), "/help"), null);
  assert.equal(pick(cmd("/run <tool> {json}"), "/run "), null);
  // Refused here: shown with its reason, never put in the box by the menu.
  assert.equal(pick(cmd("/setup", "not here"), "/se"), null);
});

test("the highlight starts on the first command that runs here", () => {
  assert.equal(firstRunnable(ITEMS), 0);
  assert.equal(firstRunnable(matches(ITEMS, "/m")), 2, "/model, past the two refused /mcp forms");
  assert.equal(firstRunnable(matches(ITEMS, "/se")), 0, "nothing runs: the first, so its reason is read");
  assert.equal(firstRunnable([]), 0);
});

test("arrows move the highlight and wrap; Esc closes", () => {
  const list = matches(ITEMS, "/m");
  assert.deepEqual(onKey("ArrowDown", false, list, 0, "/m"), { do: "move", active: 1 });
  assert.deepEqual(onKey("ArrowDown", false, list, 2, "/m"), { do: "move", active: 0 });
  assert.deepEqual(onKey("ArrowUp", false, list, 0, "/m"), { do: "move", active: 2 });
  assert.deepEqual(onKey("Escape", false, list, 0, "/m"), { do: "dismiss" });
  assert.deepEqual(onKey("a", false, list, 0, "/m"), { do: "pass" });
});

test("Enter and Tab complete, and get out of the way when there is nothing to complete", () => {
  const help = matches(ITEMS, "/he");
  assert.deepEqual(onKey("Enter", false, help, 0, "/he"), { do: "complete", text: "/help" });
  assert.deepEqual(onKey("Tab", false, help, 0, "/he"), { do: "complete", text: "/help" });
  // Typed in full: Enter sends it, Tab leaves the box.
  assert.deepEqual(onKey("Enter", false, matches(ITEMS, "/help"), 0, "/help"), { do: "pass" });
  assert.deepEqual(onKey("Tab", false, matches(ITEMS, "/help"), 0, "/help"), { do: "pass" });
  // Refused here: Enter sends what was typed and the server says why.
  assert.deepEqual(onKey("Enter", false, matches(ITEMS, "/se"), 0, "/se"), { do: "pass" });
  // Shift+Enter is a new line and Shift+Tab goes back, menu or not.
  assert.deepEqual(onKey("Enter", true, help, 0, "/he"), { do: "pass" });
  assert.deepEqual(onKey("Tab", true, help, 0, "/he"), { do: "pass" });
});

test("a closed menu takes no key", () => {
  for (const key of ["ArrowDown", "ArrowUp", "Escape", "Enter", "Tab"]) {
    assert.deepEqual(onKey(key, false, [], 0, "hello"), { do: "pass" });
  }
});
