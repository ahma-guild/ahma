import assert from "node:assert/strict";
import { test } from "node:test";
import { changedRegions, initialState, reduce } from "../src/store.ts";
import { matching, shownOpen } from "../src/tools.ts";
import type { ToolGroup } from "../src/wire.ts";

const group = (title: string, tools: [string, string | null][], on = true): ToolGroup => ({
  key: title === "ahma" ? "ahma" : `server:${title}`,
  title,
  on,
  reached: "built in",
  status: `${tools.length} tools`,
  tools: tools.map(([name, about]) => ({ name, about, mark: null })),
});

const GROUPS: ToolGroup[] = [
  group("ahma", [
    ["await", "Wait for an operation."],
    ["run_terminal_command", "Run a shell command in the sandbox."],
    ["status", null],
  ]),
  group("search", [["search::web", "Search the web."]]),
  group("idle", [], false),
];

const shape = (groups: ToolGroup[]): [string, string[]][] => groups.map((g) => [g.title, g.tools.map((t) => t.name)]);

test("a tool is found by its mark, so the always-allowed ones can be listed", () => {
  const marked: ToolGroup[] = GROUPS.map((g) => ({
    ...g,
    tools: g.tools.map((t) => (t.name === "status" || t.name === "search::web" ? { ...t, mark: { kind: "allowed", label: "always allowed here" } } : t)),
  }));
  assert.deepEqual(shape(matching(marked, "always allowed")), [
    ["ahma", ["status"]],
    ["search", ["search::web"]],
  ]);
  // An unmarked tool does not match "null" or "undefined".
  assert.deepEqual(matching(GROUPS, "undefined"), []);
});

test("with nothing typed every group is listed, the one with no tools included", () => {
  assert.equal(matching(GROUPS, ""), GROUPS, "nothing is copied when nothing is filtered");
  assert.equal(matching(GROUPS, "   "), GROUPS);
});

test("typing narrows to the tools whose name or description has the text, whatever its case", () => {
  assert.deepEqual(shape(matching(GROUPS, "WAIT")), [["ahma", ["await"]]]);
  assert.deepEqual(shape(matching(GROUPS, "sandbox")), [["ahma", ["run_terminal_command"]]]);
  assert.deepEqual(shape(matching(GROUPS, "  web ")), [["search", ["search::web"]]]);
  // A tool with no description is found by its name and does not match "null".
  assert.deepEqual(shape(matching(GROUPS, "status")), [["ahma", ["status"]]]);
  assert.deepEqual(matching(GROUPS, "null"), []);
});

test("a group named by the text keeps all its tools, and one with none is still found by name", () => {
  assert.deepEqual(shape(matching(GROUPS, "ahma")), [["ahma", ["await", "run_terminal_command", "status"]]]);
  assert.deepEqual(shape(matching(GROUPS, "idle")), [["idle", []]]);
  // "search" names the server and its tool: the group is listed once.
  assert.deepEqual(shape(matching(GROUPS, "search")), [["search", ["search::web"]]]);
});

test("filtering leaves the server's groups as they were", () => {
  const before = JSON.stringify(GROUPS);
  const found = matching(GROUPS, "await");
  assert.notEqual(found[0], GROUPS[0]);
  assert.equal(found[0]?.status, GROUPS[0]?.status, "what a group says of itself is the server's, not recounted");
  assert.equal(JSON.stringify(GROUPS), before);
});

test("a group shows its tools when it was opened, and every match while filtering", () => {
  const opened = new Set(["server:search"]);
  assert.equal(shownOpen(opened, "ahma", ""), false, "closed until asked: sixty tools are not a first glance");
  assert.equal(shownOpen(opened, "server:search", ""), true);
  assert.equal(shownOpen(opened, "ahma", "wait"), true, "a match hidden in a closed group is not found");
  assert.equal(shownOpen(opened, "ahma", "  "), false);
});

test("tools are a region of their own, not resent while a reply streams", () => {
  const tools = { summary: "ahma's tools on · 3 tools · no MCP servers", groups: GROUPS };
  const first = reduce(initialState, { protocol: 1, rev: 1, tools });
  assert.deepEqual(first.tools, tools);
  assert.ok(changedRegions(initialState, first).includes("tools"));
  const next = reduce(first, { protocol: 1, rev: 2, chat: { entries: [] } });
  assert.equal(next.tools, first.tools);
  assert.deepEqual(changedRegions(first, next), ["chat"]);
});
