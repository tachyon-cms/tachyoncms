// A dead cookie reads as signed out, not as a 401, so a signed-out caller still gets 200 from
// public reads. These are the hints that the session may have died; only `me` decides.

import type { Abilities } from "#lib/users/roles.ts";

const read = new Set<string>();
/** `me`'s answer: the user's id, null when signed out, undefined when there was none. */
export type MeAnswer = string | null | undefined;
/** What `me` says beside the id, so a role or abilities change under the same id shows (D19),
 * and a new email or name follows. */
export type MeSummary = { id: string; role: string; abilities?: Abilities; email?: string; name?: string };
type Listener = (id: string | null, me?: MeSummary) => void;
const listeners = new Set<Listener>();
let checking: Promise<MeAnswer> | undefined;
let lastFocusCheck = -Infinity;

/** Remembers that this session could read `key` (an API path), so a later 403/404 on it is suspect. */
export function noteRead(key: string): void {
  read.add(key);
}

/** Calls `cb` with each answer `GET /api/auth/me` gives after a hint: null when signed out,
 * else the user's id, which may not be the one this page has, and their role and abilities.
 * Returns the unsubscribe. */
export function onMe(cb: Listener): () => void {
  listen();
  listeners.add(cb);
  return () => listeners.delete(cb);
}

/** What the client reports after each failed answer. */
export function noteFailure(status: number, key: string): void {
  // Sign-in refusals are 401 by design, and `me`'s own 401 is the answer, not a hint.
  if (key === "/api/auth/login" || key === "/api/auth/me") return;
  if (status === 401 || ((status === 403 || status === 404) && wasRead(key))) void checkMe();
}

/** Whether this session read `key`; a document or global counts when its collection's list was. */
export function wasRead(key: string): boolean {
  return read.has(key) || read.has(key.slice(0, key.lastIndexOf("/")));
}

/** `me`'s body as a summary, or undefined when it isn't one: a malformed answer is no answer. */
function summary(v: unknown): MeSummary | undefined {
  const me = (typeof v === "object" && v ? v : {}) as Record<string, unknown>;
  const { abilities } = me;
  const abilitiesOk = abilities === undefined || (typeof abilities === "object" && abilities !== null && !Array.isArray(abilities));
  return typeof me.id === "string" && typeof me.role === "string" && abilitiesOk ? (me as MeSummary) : undefined;
}

/** Asks `GET /api/auth/me`, sharing a check already under way, and tells the listeners. */
export function checkMe(): Promise<MeAnswer> {
  checking ??= fetch("/api/auth/me", { credentials: "same-origin", redirect: "error" })
    .then(async (res): Promise<MeSummary | null | undefined> => {
      if (res.status === 401) return null;
      return res.ok ? summary(await res.json()) : undefined;
    })
    .catch(() => undefined) // No answer says nothing about the session.
    .then((me) => {
      if (me === null) for (const cb of listeners) cb(null);
      else if (me) for (const cb of listeners) cb(me.id, me);
      return me && me.id;
    })
    .finally(() => (checking = undefined));
  return checking;
}

let listening = false;
function listen() {
  if (listening || typeof document === "undefined") return;
  listening = true;
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState !== "visible" || Date.now() - lastFocusCheck < 60_000) return;
    lastFocusCheck = Date.now();
    void checkMe();
  });
}
