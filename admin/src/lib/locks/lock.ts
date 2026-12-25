import { request } from "#lib/api/client.ts";
import { ApiError } from "#lib/api/errors.ts";
import type { Schema } from "#lib/session.svelte.ts";

export type Holder = { id: string; name: string | null };
export type LockEvent =
  | { kind: "held"; until: string }
  | { kind: "locked"; by: Holder; lastActive: string; self: boolean; retake: boolean }
  | { kind: "taken"; by: Holder }
  | { kind: "lapsed" }
  | { kind: "off" }
  | { kind: "refused" };

export type Lock = {
  take(takeOver?: boolean): Promise<LockEvent>;
  activity(): void;
  visible(shown: boolean): void;
  taken(by: Holder): void;
  release(keepalive?: boolean): void;
  headers(): Record<string, string>;
  stop(): void;
};

/** How long a lock on `schema`'s documents lasts, in seconds, or null when they don't lock (P7). */
export function lockSeconds(schema: Schema): number | null {
  const l = schema.lockDocuments;
  if (l === false || schema.slug === "users" || schema.slug === "folders") return null;
  return typeof l === "object" && l ? l.duration : 300;
}

/** Whoever took the lock when a renew comes back with a new token: the server can't say. */
const SOMEONE: Holder = { id: "", name: null };
const RETRIES = 5;

let current: Lock | null = null;

/** The current lock's write headers, or none without one. */
export const lockHeaders = (): Record<string, string> => current?.headers() ?? {};

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The take-renew-release loop for the document at `path` (D9). The token lives only in
 * this closure: never in storage, a URL or page state. */
export function createLock(o: { path: string; seconds: number; me: string; on: (e: LockEvent) => void; now?: () => number }): Lock {
  const url = `${o.path}/lock`;
  const now = o.now ?? Date.now;
  let token: string | null = null;
  let timer: ReturnType<typeof setInterval> | undefined;
  let lastActivity = now();
  let active = false;
  let shown = true;
  let lapsed = false;
  let busy = false;
  let stopped = false;

  const halt = () => {
    clearInterval(timer);
    timer = undefined;
  };
  const emit = (e: LockEvent) => {
    if (!stopped) o.on(e);
    return e;
  };
  const give = (t: string, keepalive = false) => {
    // A same-origin fetch, so a pagehide's release still carries the cookie; failures don't matter.
    fetch(url, { method: "DELETE", keepalive, credentials: "same-origin", headers: { "tachyon-lock-token": t } }).catch(() => {});
  };
  const lost = (by: Holder) => {
    token = null;
    halt();
    return emit({ kind: "taken", by });
  };

  const tick = () => {
    if (now() - lastActivity >= o.seconds * 1000) {
      halt();
      lapsed = true;
      emit({ kind: "lapsed" });
    } else if (shown && active && !busy) {
      active = false;
      // A renew that fails outright tries again at the next tick.
      take().catch(() => {});
    }
  };

  async function post(takeOver?: boolean): Promise<{ lockToken: string; until: string }> {
    const json = { ...(token ? { lockToken: token } : {}), ...(takeOver ? { takeOver: true } : {}) };
    for (let tries = 0; ; tries++) {
      try {
        return await request("POST", url, { json });
      } catch (e) {
        if (!(e instanceof ApiError && e.status === 503 && e.code === "busy") || tries >= RETRIES) throw e;
        const wait = e.extra.retryAfter;
        await sleep((typeof wait === "number" ? wait : 1) * 1000);
      }
    }
  }

  async function take(takeOver?: boolean): Promise<LockEvent> {
    const sent = token;
    busy = true;
    try {
      const r = await post(takeOver);
      if (stopped) {
        // Nobody is left to use it.
        if (r.lockToken !== sent) give(r.lockToken);
        return { kind: "held", until: r.until };
      }
      if (sent && !takeOver && r.lockToken !== sent) {
        // The lock lapsed or was taken over and released: the form may be behind what's stored.
        give(r.lockToken);
        return lost(SOMEONE);
      }
      token = r.lockToken;
      lapsed = false;
      halt();
      timer = setInterval(tick, (o.seconds * 1000) / 3);
      return emit({ kind: "held", until: r.until });
    } catch (e) {
      if (!(e instanceof ApiError)) throw e;
      if (e.status === 409 && e.code === "locked") {
        token = null;
        halt();
        return emit({
          kind: "locked",
          by: e.extra.lockedBy as Holder,
          lastActive: String(e.extra.lastActive),
          self: (e.extra.lockedBy as Holder | undefined)?.id === o.me,
          retake: sent !== null,
        });
      }
      if (e.status === 409 && e.code === "lock_taken") return lost(e.extra.takenBy as Holder);
      if (e.status === 404 || e.status === 403) {
        token = null;
        halt();
        return emit({ kind: e.status === 404 && e.code === "locking_off" ? "off" : "refused" });
      }
      throw e;
    } finally {
      busy = false;
    }
  }

  const lock: Lock = {
    take,
    activity() {
      lastActivity = now();
      active = true;
      if (lapsed && token) {
        lapsed = false;
        take().catch(() => {});
      }
    },
    visible(v) {
      shown = v;
      if (!v) halt();
      // Only a lock this tab holds is taken again; a lost one waits for the person.
      else if (token && !busy) take().catch(() => {});
    },
    taken: (by) => void lost(by),
    release(keepalive = false) {
      halt();
      if (token) give(token, keepalive);
      token = null;
    },
    headers: () => ({ "tachyon-if-not-locked": "true", ...(token ? { "tachyon-lock-token": token } : {}) }),
    stop() {
      stopped = true;
      halt();
      if (current === lock) current = null;
    },
  };
  current = lock;
  return lock;
}
