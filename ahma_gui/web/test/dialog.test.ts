import assert from "node:assert/strict";
import { test } from "node:test";
import { foundRow, keepsPlace, moveRow, rowIntent, sameDialog, startRow } from "../src/dialog.ts";
import type { Dialog, DialogRow } from "../src/wire.ts";

const picker = (current: number | null): Dialog => ({
  id: "model",
  title: "Select model",
  status: null,
  sections: [],
  choices: ["a / one", "a / two", "b / three"].map((value, i) => ({ value, current: i === current })),
});

const help: Dialog = {
  id: "help",
  title: "Help",
  status: null,
  sections: [{ heading: "On this page", rows: [{ term: "/", text: "Lists every command.", tone: null, action: null }] }],
  choices: [],
};

const setting = (key: string, on: boolean, found = false): DialogRow => ({
  term: key,
  text: on ? "on" : "off",
  tone: found ? "found" : null,
  action: { value: `set:${key}=${on ? "off" : "on"}`, label: on ? "Turn off" : "Turn on" },
});

const settings = (rows: DialogRow[]): Dialog => ({
  id: "settings",
  title: "Settings",
  status: null,
  sections: [
    { heading: "Sandbox", rows: [{ term: "Defer lock", text: "off", tone: null, action: null }] },
    { heading: "Tools", rows },
  ],
  choices: [],
});

test("a picker starts on the row in use, else on the first", () => {
  assert.equal(startRow(picker(1)), 1);
  assert.equal(startRow(picker(null)), 0);
});

test("a dialog with nothing to choose starts on its text", () => {
  assert.equal(startRow(help), -1);
});

test("arrows move one row and stop at the ends; Home and End reach them", () => {
  assert.equal(moveRow("ArrowDown", 0, 3), 1);
  assert.equal(moveRow("ArrowDown", 2, 3), 2, "no wrap: a held key stops at the end");
  assert.equal(moveRow("ArrowUp", 1, 3), 0);
  assert.equal(moveRow("ArrowUp", 0, 3), 0);
  assert.equal(moveRow("Home", 2, 3), 0);
  assert.equal(moveRow("End", 0, 3), 2);
});

test("any other key, or an empty list, moves nothing", () => {
  assert.equal(moveRow("Enter", 0, 3), null);
  assert.equal(moveRow("a", 1, 3), null);
  assert.equal(moveRow("ArrowDown", 0, 0), null);
});

test("a dialog sent again unchanged is the same; a changed row is not", () => {
  assert.ok(sameDialog(picker(1), picker(1)));
  assert.ok(sameDialog(null, null));
  assert.ok(!sameDialog(picker(1), picker(2)), "the row in use moved");
  assert.ok(!sameDialog(picker(1), null));
  assert.ok(!sameDialog(help, picker(null)));
});

test("a row's button sends its action with the dialog's id; a row without one sends nothing", () => {
  const dialog = settings([setting("tools.skip_probes", false)]);
  const [plain, acts] = dialog.sections.map((s) => s.rows[0] as DialogRow);
  assert.deepEqual(rowIntent(dialog, acts as DialogRow), {
    type: "act_in_dialog",
    id: "settings",
    action: "set:tools.skip_probes=on",
  });
  assert.equal(rowIntent(dialog, plain as DialogRow), null);
});

test("the row that was looked for is named by its place", () => {
  assert.equal(foundRow(settings([setting("a", true), setting("b", true, true)])), "1:1");
  assert.equal(foundRow(settings([setting("a", true)])), null);
  assert.equal(foundRow(null), null);
});

test("a dialog that changed under the reader keeps its place; another one, or a picker, does not", () => {
  const off = settings([setting("a", false)]);
  const on = { ...settings([setting("a", true)]), status: "Saved." };
  assert.ok(!sameDialog(off, on), "it is drawn again");
  assert.ok(keepsPlace(off, on));
  assert.ok(!keepsPlace(null, on));
  assert.ok(!keepsPlace(help, on));
  assert.ok(!keepsPlace(picker(1), picker(2)));
});
