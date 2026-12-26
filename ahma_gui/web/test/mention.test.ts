import assert from "node:assert/strict";
import { test } from "node:test";
import { MORE, NO_MATCH, SEARCHING, answer, asFound, note, onKey, open, opens, pasted, queryAt, replacement, rows, typed } from "../src/mention.ts";
import type { Picker } from "../src/mention.ts";
import type { Found, FoundFile } from "../src/wire.ts";

// The `@` file list's rules (SPEC R-GUI.17), which are the terminal's
// (`ahma_tui` R24.17.2 to R24.17.5), held here without a browser.

/** A file as the server sends it: what it is written as is the server's to say. */
const file = (path: string, written = path): FoundFile => ({ path, written, size: "1 B" });
const found = (paths: string[], truncated = false): Found => ({ files: paths.map((p) => file(p)), truncated });
const ok = (paths: string[], truncated = false) => ({ ok: true as const, value: found(paths, truncated) });
const paths = (p: Picker): string[] => rows(p).map((f) => f.path);

/** A list at `start` whose first search answered with `files`. */
function listed(files: string[], start = 0): Picker {
  const [p, search] = open(start, 1);
  return answer(p, search.id, ok(files), 2)[0];
}

test("an @ starts a name only where a word starts", () => {
  assert.equal(opens("@", 1), true);
  assert.equal(opens("see @", 5), true);
  assert.equal(opens("see\n@", 5), true, "the start of a line");
  assert.equal(opens("see\t@", 5), true);
  assert.equal(opens("bob@", 4), false, "an address is text");
  assert.equal(opens("(@", 2), false);
  assert.equal(opens("see @x", 5), true, "the @ is before the cursor, whatever follows");
  assert.equal(opens("see ", 4), false, "no @ was typed");
  assert.equal(opens("", 0), false);
});

test("pasted or dropped text is not typed", () => {
  assert.equal(pasted("insertFromPaste"), true);
  assert.equal(pasted("insertFromDrop"), true);
  assert.equal(pasted("insertFromPasteAsQuotation"), true);
  assert.equal(pasted("insertText"), false);
  assert.equal(pasted("insertCompositionText"), false);
  assert.equal(pasted("deleteContentBackward"), false);
  assert.equal(pasted(""), false);
});

test("what is typed of the name is what follows the @, up to the cursor", () => {
  assert.equal(queryAt("see @", 5, 4), "");
  assert.equal(queryAt("see @pla", 8, 4), "pla");
  assert.equal(queryAt("see @plan more", 7, 4), "pl", "the cursor is in the name");
});

test("white space, a lost @ or a cursor before it ends the name", () => {
  assert.equal(queryAt("see @bob ", 9, 4), null, "a space ended it");
  assert.equal(queryAt("see @bob\n", 9, 4), null, "so does a new line");
  assert.equal(queryAt("see ", 4, 4), null, "Backspace took the @");
  assert.equal(queryAt("see @pla", 4, 4), null, "the cursor is before the @");
  assert.equal(queryAt("see @pla", -1, 4), null, "text is selected: there is no cursor");
  assert.equal(queryAt("xsee @pla", 9, 4), null, "the text moved: that is not the @");
});

test("opening asks for the workspace's files", () => {
  const [p, search] = open(4, 1);
  assert.deepEqual(search, { id: 1, query: "" });
  assert.equal(p.start, 4);
  assert.equal(note(p), SEARCHING);
  assert.deepEqual(paths(p), []);
});

test("one search is on its way at a time, and what is typed then is asked next", () => {
  const [p0, first] = open(0, 1);
  const [p1, none1] = typed(p0, "p", 2);
  const [p2, none2] = typed(p1, "pl", 3);
  assert.equal(none1, null);
  assert.equal(none2, null, "one is on its way");

  const [p3, second] = answer(p2, first.id, ok(["README.md", "docs/plan.md"]), 4);
  assert.deepEqual(second, { id: 4, query: "pl" }, "what is typed has changed since");
  assert.deepEqual(paths(p3), ["docs/plan.md"], "what came is narrowed by what is typed now");

  const [p4, done] = answer(p3, 4, ok(["docs/plan.md"]), 5);
  assert.equal(done, null);
  assert.equal(p4.asked, null);

  // Idle again: the next change asks at once. The same text asks nothing.
  const [, third] = typed(p4, "pla", 6);
  assert.deepEqual(third, { id: 6, query: "pla" });
  const [same, nothing] = typed(p4, "pl", 7);
  assert.equal(same, p4, "the same list, not a copy");
  assert.equal(nothing, null);
});

test("a row shown always matches what is typed, whatever its case", () => {
  const p = listed(["README.md", "docs/Plan.md", "src/lib.rs"]);
  const [narrowed] = typed(p, "PLAN", 3);
  assert.deepEqual(paths(narrowed), ["docs/Plan.md"]);
  const [none] = typed(narrowed, "PLANz", 4);
  assert.deepEqual(paths(none), []);
  assert.equal(note(none), SEARCHING, "its answer is on its way");
});

test("an answer that is not waited for changes nothing", () => {
  const [p, search] = open(0, 1);
  const [stale, asks] = answer(p, 99, ok(["stale.md"]), 2);
  assert.equal(stale, p);
  assert.equal(asks, null);

  const [shown] = answer(p, search.id, ok(["a.md"]), 2);
  const [again] = answer(shown, search.id, { ok: false, why: "late" }, 3);
  assert.equal(again, shown, "answered twice");
});

test("what the server will not find is its sentence, and nothing matching says so", () => {
  const [p, search] = open(0, 1);
  const why = "This session cannot reach its worker, so nothing can be read.";
  const [refused] = answer(p, search.id, { ok: false, why }, 2);
  assert.equal(note(refused), why);
  assert.deepEqual(paths(refused), []);

  const [empty] = answer(p, search.id, ok([]), 2);
  assert.equal(note(empty), NO_MATCH);
  assert.equal(note(listed(["a.md"])), null, "rows are their own answer");

  // Typing on asks again, and the refusal is not shown as its answer.
  const [retyped, retry] = typed(refused, "a", 3);
  assert.deepEqual(retry, { id: 3, query: "a" });
  assert.equal(note(retyped), SEARCHING);
});

test("a listing that was cut says there is more", () => {
  const [p, search] = open(0, 1);
  const [cut] = answer(p, search.id, ok(["a.md"], true), 2);
  assert.equal(note(cut), MORE);
  assert.equal(note(answer(p, search.id, ok(["a.md"]), 2)[0]), null);
});

test("choosing writes what the server said, in place of the @ and what was typed, with one space", () => {
  assert.deepEqual(replacement("see @pla", 4, 8, file("docs/plan.md")), { from: 4, to: 8, insert: "docs/plan.md " });
  assert.deepEqual(replacement("see @pla now", 4, 8, file("docs/plan.md")), { from: 4, to: 8, insert: "docs/plan.md" }, "a space already follows");
  assert.deepEqual(replacement("see @pla\nnow", 4, 8, file("docs/plan.md")), { from: 4, to: 8, insert: "docs/plan.md" }, "so does a new line");
  // The quoting is the server's: the page writes it as given, and composes none.
  assert.deepEqual(replacement("@", 0, 1, file("a b.md", "`a b.md`")), { from: 0, to: 1, insert: "`a b.md` " });
});

test("arrows move and wrap; Esc closes", () => {
  const p = listed(["a.md", "b.md", "c.md"]);
  assert.deepEqual(onKey("ArrowDown", false, p), { do: "move", active: 1 });
  assert.deepEqual(onKey("ArrowUp", false, p), { do: "move", active: 2 });
  assert.deepEqual(onKey("ArrowDown", false, { ...p, active: 2 }), { do: "move", active: 0 });
  assert.deepEqual(onKey("Escape", false, p), { do: "dismiss" });
  assert.deepEqual(onKey("a", false, p), { do: "pass" });
});

test("Enter and Tab choose the highlighted file, and Shift never does", () => {
  const p = { ...listed(["a.md", "b.md"]), active: 1 };
  assert.deepEqual(onKey("Enter", false, p), { do: "choose", file: file("b.md") });
  assert.deepEqual(onKey("Tab", false, p), { do: "choose", file: file("b.md") });
  assert.deepEqual(onKey("Enter", true, p), { do: "pass" }, "Shift+Enter is a new line");
  assert.deepEqual(onKey("Tab", true, p), { do: "pass" }, "Shift+Tab goes back");
});

test("Enter waits while a search is on its way, and sends when there is nothing to choose", () => {
  const [searching] = open(0, 1);
  assert.deepEqual(onKey("Enter", false, searching), { do: "hold" }, "never sends half a name");
  assert.deepEqual(onKey("Tab", false, searching), { do: "hold" });
  assert.deepEqual(onKey("ArrowDown", false, searching), { do: "pass" }, "nothing to move in");
  assert.deepEqual(onKey("Escape", false, searching), { do: "dismiss" });

  const none = listed([]);
  assert.deepEqual(onKey("Enter", false, none), { do: "pass" }, "the message is sent as typed");
  assert.deepEqual(onKey("Tab", false, none), { do: "pass" }, "Tab leaves the box");

  const [refused] = answer(searching, 1, { ok: false, why: "no" }, 2);
  assert.deepEqual(onKey("Enter", false, refused), { do: "pass" });

  // Rows from an older answer that still match are there to choose at once.
  const [narrowing] = typed(listed(["docs/plan.md"]), "pl", 3);
  assert.equal(narrowing.asked?.query, "pl");
  assert.equal(onKey("Enter", false, narrowing).do, "choose");
});

test("the highlight goes to the first row when the text changes, and stays on its file when the list does", () => {
  const p = { ...listed(["a.md", "b.md", "c.md"]), active: 1 };
  const [retyped, search] = typed(p, "md", 3);
  assert.equal(retyped.active, 0);
  assert.deepEqual(search, { id: 3, query: "md" });

  const on = { ...retyped, active: 1 };
  assert.equal(rows(on)[on.active]?.path, "b.md");
  const [replaced] = answer(on, 3, ok(["z.md", "y.md", "b.md"]), 4);
  assert.equal(rows(replaced)[replaced.active]?.path, "b.md");
  const [gone] = answer(on, 3, ok(["z.md"]), 4);
  assert.equal(gone.active, 0, "its file is no longer listed");
});

test("the server's answer is taken only when it is files found", () => {
  const good = { files: [{ path: "docs/plan.md", written: "docs/plan.md", size: "2 B" }], truncated: true };
  assert.deepEqual(asFound(good), good);
  assert.deepEqual(asFound({ files: [], truncated: false }), { files: [], truncated: false });
  // A field the page does not know is left behind.
  assert.deepEqual(asFound({ files: [{ ...good.files[0], extra: 1 }], truncated: false })?.files[0], good.files[0]);

  for (const bad of [
    null,
    [],
    "files",
    { files: [] },
    { files: "none", truncated: false },
    { entries: [], truncated: false },
    { files: [{ path: "a.md", size: "2 B" }], truncated: false },
    { files: [{ path: "a.md", written: 7, size: "2 B" }], truncated: false },
    { files: [{ path: "", written: "", size: "2 B" }], truncated: false },
    { files: [{ path: "a.md", written: "a.md", size: null }], truncated: false },
    { files: [null], truncated: false },
  ]) {
    assert.equal(asFound(bad), null, JSON.stringify(bad));
  }
});
