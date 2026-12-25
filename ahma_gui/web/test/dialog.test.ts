import assert from "node:assert/strict";
import { test } from "node:test";
import { moveRow, sameDialog, startRow } from "../src/dialog.ts";
import type { Dialog } from "../src/wire.ts";

const picker = (current: number | null): Dialog => ({
  id: "model",
  title: "Select model",
  sections: [],
  choices: ["a / one", "a / two", "b / three"].map((value, i) => ({ value, current: i === current })),
});

const help: Dialog = {
  id: "help",
  title: "Help",
  sections: [{ heading: "On this page", rows: [{ term: "/", text: "Lists every command." }] }],
  choices: [],
};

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
