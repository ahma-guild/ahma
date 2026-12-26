import assert from "node:assert/strict";
import { test } from "node:test";
import { answer, asDocument, asFolder, backToFolder, countLine, crumbs, enter, go, matchingEntries, refresh, start } from "../src/files.ts";
import type { Ask, Files } from "../src/files.ts";
import type { FileEntry, Folder } from "../src/wire.ts";

const dir = (name: string): FileEntry => ({ name, label: name, is_dir: true, size: null });
const file = (name: string, size = "1 B"): FileEntry => ({ name, label: name, is_dir: false, size });
const folder = (entries: FileEntry[], truncated = false): Folder => ({ entries, truncated });

/** Give every request its own number, as the view does. */
function counter(): () => number {
  let n = 0;
  return () => ++n;
}

/** A panel showing `entries` at the workspace. */
function opened(entries: FileEntry[], next: () => number): Files {
  const [f, ask] = start(next());
  return answer(f, ask, { ok: true, value: folder(entries) });
}

const names = (ask: Ask): [string, string[]] => [ask.want, ask.path];

test("the panel starts at the workspace and asks for it", () => {
  const [f, ask] = start(1);
  assert.deepEqual(names(ask), ["folder", []]);
  assert.deepEqual(f.trail, []);
  assert.equal(f.folder.is, "loading");
  assert.equal(f.doc, null);

  const shown = answer(f, ask, { ok: true, value: folder([dir("docs"), file("README.md")]) });
  assert.equal(shown.folder.is, "ready");
  assert.deepEqual(shown.folder.is === "ready" && shown.folder.value.entries.map((e) => e.name), ["docs", "README.md"]);
});

test("choosing a folder asks for it by the names walked from the workspace", () => {
  const next = counter();
  const at = opened([dir("docs")], next);
  const [inDocs, ask] = enter(at, dir("docs"), next());
  assert.deepEqual(names(ask), ["folder", ["docs"]]);
  assert.equal(inDocs.folder.is, "loading");

  const shown = answer(inDocs, ask, { ok: true, value: folder([dir("plans")]) });
  const [, deeper] = enter(shown, dir("plans"), next());
  assert.deepEqual(names(deeper), ["folder", ["docs", "plans"]]);
});

test("the name asked with is the name as it is; the name shown is the label", () => {
  const next = counter();
  const odd: FileEntry = { name: "a\u202eb", label: "a\\u{202E}b", is_dir: true, size: null };
  const [f, ask] = enter(opened([odd], next), odd, next());
  assert.deepEqual(ask.path, ["a\u202eb"]);
  assert.deepEqual(
    crumbs(f.trail).map((c) => c.label),
    ["Workspace", "a\\u{202E}b"],
  );
});

test("an answer for a folder that was left is dropped", () => {
  const next = counter();
  const at = opened([dir("a"), dir("b")], next);
  const [inA, askA] = enter(at, dir("a"), next());
  const [inB, askB] = go(inA, 0, next());

  const late = answer(inB, askA, { ok: true, value: folder([file("from-a")]) });
  assert.equal(late, inB, "nothing changed");
  const shown = answer(late, askB, { ok: true, value: folder([file("from-root")]) });
  assert.deepEqual(shown.folder.is === "ready" && shown.folder.value.entries.map((e) => e.name), ["from-root"]);
  // And a second answer to a request already answered changes nothing.
  assert.equal(answer(shown, askB, { ok: false, why: "late" }), shown);
});

test("choosing a file opens it over the folder, which is kept for the way back", () => {
  const next = counter();
  const at = opened([file("guide.md")], next);
  const [reading, ask] = enter(at, file("guide.md"), next());
  assert.deepEqual(names(ask), ["document", ["guide.md"]]);
  assert.equal(reading.doc?.label, "guide.md");
  assert.equal(reading.doc?.body.is, "loading");
  assert.equal(reading.folder, at.folder, "the folder is still there");

  const read = answer(reading, ask, { ok: true, value: { kind: "text", text: "hello" } });
  assert.deepEqual(read.doc?.body, { is: "ready", value: { kind: "text", text: "hello" } });

  const back = backToFolder(read);
  assert.equal(back.doc, null);
  assert.equal(back.folder, at.folder);
});

test("an answer for a document that was closed, or replaced, is dropped", () => {
  const next = counter();
  const at = opened([file("a.md"), file("b.md")], next);
  const [readingA, askA] = enter(at, file("a.md"), next());

  const closed = backToFolder(readingA);
  assert.equal(answer(closed, askA, { ok: true, value: { kind: "text", text: "a" } }), closed);

  const [readingB, askB] = enter(closed, file("b.md"), next());
  assert.equal(answer(readingB, askA, { ok: true, value: { kind: "text", text: "a" } }), readingB);
  const read = answer(readingB, askB, { ok: true, value: { kind: "text", text: "b" } });
  assert.deepEqual(read.doc?.body, { is: "ready", value: { kind: "text", text: "b" } });
});

test("what is not shown is said in the server's words, where it would have been", () => {
  const next = counter();
  const at = opened([dir("target"), file("big.md")], next);

  const [inTarget, askFolder] = enter(at, dir("target"), next());
  const refused = answer(inTarget, askFolder, { ok: false, why: "target is not shown" });
  assert.deepEqual(refused.folder, { is: "failed", why: "target is not shown" });
  // The way back is still there.
  assert.deepEqual(
    crumbs(refused.trail).map((c) => c.label),
    ["Workspace", "target"],
  );

  const [reading, askDoc] = enter(at, file("big.md"), next());
  const tooLarge = answer(reading, askDoc, { ok: false, why: "big.md is too large to show: 2000000 bytes" });
  assert.deepEqual(tooLarge.doc?.body, { is: "failed", why: "big.md is too large to show: 2000000 bytes" });
  assert.equal(tooLarge.folder, at.folder);
});

test("a crumb goes to its folder and closes the document", () => {
  const next = counter();
  let f = opened([dir("docs")], next);
  let ask: Ask;
  [f, ask] = enter(f, dir("docs"), next());
  f = answer(f, ask, { ok: true, value: folder([dir("plans")]) });
  [f, ask] = enter(f, dir("plans"), next());
  f = answer(f, ask, { ok: true, value: folder([file("p.md")]) });
  [f, ask] = enter(f, file("p.md"), next());

  const all = crumbs(f.trail);
  assert.deepEqual(
    all.map((c) => [c.label, c.depth]),
    [
      ["Workspace", 0],
      ["docs", 1],
      ["plans", 2],
    ],
  );

  const [up, upAsk] = go(f, 1, next());
  assert.deepEqual(names(upAsk), ["folder", ["docs"]]);
  assert.equal(up.doc, null);
  assert.equal(up.folder.is, "loading");
  // The document's late answer has nowhere to go.
  assert.equal(answer(up, ask, { ok: true, value: { kind: "text", text: "p" } }), up);

  const [, rootAsk] = go(up, 0, next());
  assert.deepEqual(names(rootAsk), ["folder", []]);
});

test("asking again asks for the folder shown, and keeps the document open", () => {
  const next = counter();
  const at = opened([file("a.md")], next);
  const [reading, askDoc] = enter(at, file("a.md"), next());
  const read = answer(reading, askDoc, { ok: true, value: { kind: "text", text: "a" } });

  const [again, ask] = refresh(read, next());
  assert.deepEqual(names(ask), ["folder", []]);
  assert.equal(again.doc, read.doc);
  // What was listed stays on screen until the new listing comes.
  assert.equal(again.folder, read.folder);
  const fresh = answer(again, ask, { ok: true, value: folder([file("a.md"), file("new.md")]) });
  assert.deepEqual(fresh.folder.is === "ready" && fresh.folder.value.entries.length, 2);
});

test("the count line says how much is listed, and when there is more", () => {
  assert.equal(countLine(folder([]), 0), "This folder is empty.");
  assert.equal(countLine(folder([file("a")]), 1), "1 item");
  assert.equal(countLine(folder([file("a"), dir("b")]), 2), "2 items");
  assert.equal(countLine(folder([file("a"), dir("b")], true), 2), "The first 2 items. This folder has more.");
  // With a filter typed: how many of them it leaves.
  assert.equal(countLine(folder([file("a"), dir("b")]), 1), "1 of 2 items");
  assert.equal(countLine(folder([file("a"), dir("b")], true), 0), "0 of the first 2 items. This folder has more.");
});

test("the filter keeps the entries whose shown name has the text", () => {
  const entries = [dir("Docs"), file("README.md"), file("notes.txt")];
  assert.equal(matchingEntries(entries, "  "), entries, "nothing typed: the same list");
  assert.deepEqual(
    matchingEntries(entries, "MD").map((e) => e.name),
    ["README.md"],
  );
  assert.deepEqual(
    matchingEntries(entries, "do").map((e) => e.name),
    ["Docs"],
  );
  assert.deepEqual(matchingEntries(entries, "zzz"), []);
});

test("an answer that is not a folder or a document is not taken for one", () => {
  assert.deepEqual(asFolder({ entries: [{ name: "a", label: "a", is_dir: false, size: "1 B" }], truncated: false }), folder([file("a")]));
  assert.deepEqual(asFolder({ entries: [{ name: "d", label: "d", is_dir: true, size: null }], truncated: true }), folder([dir("d")], true));
  const notFolders: unknown[] = [
    null,
    "x",
    [],
    {},
    { entries: "x", truncated: false },
    { entries: [], truncated: "no" },
    { entries: [{ name: 1, label: "a", is_dir: false, size: null }], truncated: false },
    { entries: [{ name: "a", label: "a", is_dir: "yes", size: null }], truncated: false },
    { entries: [{ name: "a", label: "a", is_dir: false, size: 4 }], truncated: false },
    { entries: [null], truncated: false },
  ];
  for (const bad of notFolders) assert.equal(asFolder(bad), null, JSON.stringify(bad));

  assert.deepEqual(asDocument({ kind: "text", text: "t" }), { kind: "text", text: "t" });
  assert.deepEqual(asDocument({ kind: "markdown", blocks: [{ t: "rule" }] }), { kind: "markdown", blocks: [{ t: "rule" }] });
  const notDocuments: unknown[] = [null, "x", {}, { kind: "text" }, { kind: "text", text: 1 }, { kind: "markdown", blocks: "x" }, { kind: "html", text: "<b>" }];
  for (const bad of notDocuments) assert.equal(asDocument(bad), null, JSON.stringify(bad));
});
