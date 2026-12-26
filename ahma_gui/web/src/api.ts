// The transport: same-origin fetches with the bearer token. The token lives in
// this module's `token` variable and nowhere else — not in the URL, storage,
// cookies or the DOM — so a reload means pairing again. The one exception is
// `ahma desktop`'s own window: there the native host puts the token on a
// frozen global before this code runs (SPEC R-DESK.2), and nothing pairs.

import { asDocument, asFolder } from "./files.ts";
import { asFound } from "./mention.ts";
import type { ErrorBody, FileDocument, Folder, Found, WireIntent, WireReport } from "./wire.ts";

let token: string | null = null;
let onUnauthorized: () => void = () => {};

/** A non-2xx answer (or no answer). `code` and `message` are the server's own. */
export class ApiError extends Error {
  status: number;
  code: string;
  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
  }
}

/** Called when an authenticated request is refused as unauthorized. */
export function setOnUnauthorized(fn: () => void): void {
  onUnauthorized = fn;
}

/** The token `ahma desktop`'s window was given, if this page is in one. */
export function desktopToken(): string | null {
  const host = (globalThis as { __ahmaDesktop?: { token?: unknown } }).__ahmaDesktop;
  return typeof host?.token === "string" && host.token !== "" ? host.token : null;
}

/** Use `ahma desktop`'s token: this page needs no pairing. */
export function adoptToken(given: string): void {
  token = given;
}

export function forgetToken(): void {
  token = null;
}

async function toApiError(res: Response): Promise<ApiError> {
  try {
    const body = (await res.json()) as Partial<ErrorBody>;
    const e = body.error;
    if (e && typeof e.code === "string" && typeof e.message === "string") {
      return new ApiError(res.status, e.code, e.message);
    }
  } catch {
    // not JSON: fall through to the generic message
  }
  return new ApiError(res.status, "http", `The server answered ${res.status}.`);
}

const UNREACHABLE = "Could not reach the server.";

/** Exchange the code the human read from the terminal for a session token. */
export async function pair(code: string): Promise<void> {
  let res: Response;
  try {
    res = await fetch("/api/pair", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ code }),
      credentials: "omit",
      cache: "no-store",
    });
  } catch {
    throw new ApiError(0, "network", UNREACHABLE);
  }
  if (!res.ok) throw await toApiError(res);
  const body = (await res.json()) as { token?: unknown };
  if (typeof body.token !== "string" || body.token === "") {
    throw new ApiError(res.status, "bad_response", "The server's answer had no token.");
  }
  token = body.token;
}

async function authed(path: string, init: RequestInit): Promise<Response> {
  if (token === null) throw new ApiError(401, "unauthorized", "Not paired.");
  let res: Response;
  try {
    res = await fetch(path, {
      ...init,
      headers: {
        ...(init.headers as Record<string, string> | undefined),
        Authorization: `Bearer ${token}`,
      },
      credentials: "omit",
      cache: "no-store",
      referrerPolicy: "no-referrer",
    });
  } catch (err) {
    if (err instanceof DOMException && err.name === "AbortError") throw err;
    throw new ApiError(0, "network", UNREACHABLE);
  }
  if (!res.ok) throw await toApiError(res);
  return res;
}

async function post(path: string, body: unknown, init: RequestInit = {}): Promise<Response> {
  try {
    return await authed(path, {
      ...init,
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
  } catch (err) {
    if (err instanceof ApiError && err.status === 401) onUnauthorized();
    throw err;
  }
}

/** Ask for something. Rejects with the server's own message when it refuses. */
export async function postIntent(intent: WireIntent): Promise<void> {
  await post("/api/intent", intent);
}

/** Tell the server what this tab is showing. Bounded, so a hung one cannot stall the next. */
export async function postReport(report: WireReport): Promise<void> {
  await post("/api/report", report, { keepalive: true, signal: AbortSignal.timeout(5000) });
}

/** Longer than the server waits for the session's worker (30 s), so its own `busy` arrives first. */
const FILES_WAIT_MS = 40_000;

/** What a route answers with, when `read` takes the answer for what was asked for. */
async function ask<T>(path: string, body: unknown, read: (value: unknown) => T | null): Promise<T> {
  const res = await post(path, body, { signal: AbortSignal.timeout(FILES_WAIT_MS) });
  let value: unknown;
  try {
    value = await res.json();
  } catch {
    value = undefined;
  }
  const got = read(value);
  if (got === null) throw new ApiError(res.status, "bad_response", "The server's answer was not understood.");
  return got;
}

/** One folder of the workspace, named by the names walked down to it (SPEC R-GUI.14). */
export function listFolder(path: readonly string[]): Promise<Folder> {
  return ask("/api/files/list", { path }, asFolder);
}

/** One document of the workspace. Rejects with the server's sentence when it is not shown. */
export function readDocument(path: readonly string[]): Promise<FileDocument> {
  return ask("/api/files/read", { path }, asDocument);
}

/**
 * The workspace's files whose path has `query`, best first, at most 50
 * (SPEC R-GUI.14). The query is what was typed, and names no place.
 */
export function findFiles(query: string): Promise<Found> {
  return ask("/api/files/find", { query }, asFound);
}

/** Open the event stream; the caller reads `response.body`. */
export function openEvents(signal: AbortSignal): Promise<Response> {
  return authed("/api/events", {
    method: "GET",
    headers: { Accept: "text/event-stream" },
    signal,
  });
}
