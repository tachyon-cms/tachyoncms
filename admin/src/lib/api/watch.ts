// A dead cookie reads as signed out, not as a 401, so a signed-out caller still gets 200 from
// public reads. These are the hints that the session may have died; only `me` decides.

const read = new Set<string>();
const listeners = new Set<() => void>();
let checking: Promise<void> | undefined;
let lastFocusCheck = -Infinity;

/** Remembers that this session could read `key` (an API path), so a later 403/404 on it is suspect. */
export function noteRead(key: string): void {
  read.add(key);
}

/** Calls `cb` when `GET /api/auth/me` answers 401 after a hint. Returns the unsubscribe. */
export function onMaybeSignedOut(cb: () => void): () => void {
  listen();
  listeners.add(cb);
  return () => listeners.delete(cb);
}

/** What the client reports after each failed answer. */
export function noteFailure(status: number, key: string): void {
  // Sign-in refusals are 401 by design, and `me`'s own 401 is the answer, not a hint.
  if (key === "/api/auth/login" || key === "/api/auth/me") return;
  // A document or global counts as read when its collection's list was.
  const known = read.has(key) || read.has(key.slice(0, key.lastIndexOf("/")));
  if (status === 401 || ((status === 403 || status === 404) && known)) void checkMe();
}

function checkMe(): Promise<void> {
  checking ??= fetch("/api/auth/me", { credentials: "same-origin", redirect: "error" })
    .then((res) => {
      if (res.status === 401) for (const cb of listeners) cb();
    })
    .catch(() => {}) // No answer says nothing about the session.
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
