import assert from "node:assert/strict";
import { test } from "node:test";
import { ApiError, adoptToken, desktopToken, forgetToken, listFolder, readDocument, setOnUnauthorized } from "../src/api.ts";

// `ahma desktop`'s window hands the page its token on a frozen global; a page
// in an ordinary browser has none and pairs with a code.
test("a token is taken only from the desktop window's global, and only a non-empty string", () => {
  const host = globalThis as { __ahmaDesktop?: unknown };
  delete host.__ahmaDesktop;
  assert.equal(desktopToken(), null);
  host.__ahmaDesktop = { token: "" };
  assert.equal(desktopToken(), null);
  host.__ahmaDesktop = { token: 42 };
  assert.equal(desktopToken(), null);
  host.__ahmaDesktop = Object.freeze({ token: "1.abc" });
  assert.equal(desktopToken(), "1.abc");
  delete host.__ahmaDesktop;
});

// The Files panel's requests (SPEC R-GUI.14): names, never a path; the token
// in a header; and an answer taken only when it is what was asked for.
test("a folder and a document are asked for by names, and a wrong answer is not taken", async () => {
  const real = globalThis.fetch;
  const calls: { url: string; init: RequestInit }[] = [];
  let reply: () => Response = () => new Response("{}");
  globalThis.fetch = ((url: string, init: RequestInit) => {
    calls.push({ url, init });
    return Promise.resolve(reply());
  }) as typeof fetch;
  let lost = 0;
  setOnUnauthorized(() => lost++);
  adoptToken("1.abc");
  try {
    reply = () => Response.json({ entries: [{ name: "a.md", label: "a.md", is_dir: false, size: "2 B" }], truncated: false });
    const folder = await listFolder(["docs", "plans"]);
    assert.deepEqual(folder, { entries: [{ name: "a.md", label: "a.md", is_dir: false, size: "2 B" }], truncated: false });
    const sent = calls[0];
    assert.equal(sent?.url, "/api/files/list");
    assert.equal(sent?.init.method, "POST");
    assert.equal(sent?.init.body, '{"path":["docs","plans"]}');
    assert.equal((sent?.init.headers as Record<string, string>)["Authorization"], "Bearer 1.abc");
    assert.equal(sent?.init.credentials, "omit");

    reply = () => Response.json({ kind: "text", text: "hello" });
    assert.deepEqual(await readDocument(["a.md"]), { kind: "text", text: "hello" });
    assert.equal(calls[1]?.url, "/api/files/read");
    assert.equal(calls[1]?.init.body, '{"path":["a.md"]}');

    // A 200 that is not what was asked for.
    reply = () => Response.json({ kind: "text", text: "a document, not a folder" });
    await assert.rejects(listFolder([]), (err) => err instanceof ApiError && err.code === "bad_response");
    reply = () => new Response("not json");
    await assert.rejects(readDocument(["a.md"]), (err) => err instanceof ApiError && err.code === "bad_response");

    // What the worker will not show comes with its own sentence.
    reply = () => Response.json({ error: { code: "not_shown", message: "big.md is too large to show: 2000000 bytes" } }, { status: 422 });
    await assert.rejects(readDocument(["big.md"]), (err) => err instanceof ApiError && err.status === 422 && err.message === "big.md is too large to show: 2000000 bytes");
    assert.equal(lost, 0);

    // A token the server no longer takes sends the page back to pairing.
    reply = () => Response.json({ error: { code: "unauthorized", message: "Not paired." } }, { status: 401 });
    await assert.rejects(listFolder([]), (err) => err instanceof ApiError && err.status === 401);
    assert.equal(lost, 1);
  } finally {
    globalThis.fetch = real;
    setOnUnauthorized(() => {});
    forgetToken();
  }
});
