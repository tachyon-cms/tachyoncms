import { ApiError } from "#lib/api/errors.ts";
import { beforeSignOut, heldRequest, type Schema, session } from "#lib/session.svelte.ts";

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
  release(keepalive?: boolean): Promise<void>;
  headers(): Record<string, string>;
  /** Resolves once no take or renew is on its way (P36). */
  idle(): Promise<void>;
  stop(): void;
};

/** How long a lock on `schema`'s documents lasts, in seconds, or null when they don't lock (P7). */
export function lockSeconds(schema: Schema): number | null {
  const l = schema.lockDocuments;
  if (l === false || schema.kind === "block" || schema.slug === "users" || schema.slug === "folders") return null;
  return typeof l === "object" && l ? l.duration : 300;
}

/** Whoever took the lock when a renew comes back with a new token: the server can't say. */
const SOMEONE: Holder = { id: "", name: null };
const RETRIES = 5;
/** How long one take or renew request may go unanswered: the server gives up on a busy row
 * after 2 s and says so (P21), so this only catches a connection that has died. */
const TAKE_TIMEOUT = 15_000;

let current: Lock | null = null;

/** For a write issued now: its lock headers, read at each send once no take or renew is on its
 * way (P36). A renew replayed after a re-sign-in may bring a new token, and a write sent beside
 * it with the old one would read as taken over. They belong to the lock open when the write
 * started: if the screen has moved to another document since, the write goes with none, and
 * the server answers on its own terms. Waiting behind a renew held for a re-sign-in says so
 * (`onHold`), and an abort ends the wait at once with nothing sent. */
export function lockHeaders(o: { signal?: AbortSignal; onHold?: () => void } = {}): () => Promise<Record<string, string>> {
  const l = current;
  return async () => {
    if (!l) return {};
    if (session.expired) o.onHold?.();
    await new Promise<void>((resolve, reject) => {
      const stop = () => reject(new DOMException("The request was cancelled.", "AbortError"));
      if (o.signal?.aborted) return stop();
      o.signal?.addEventListener("abort", stop, { once: true });
      void l.idle().then(() => {
        o.signal?.removeEventListener("abort", stop);
        resolve();
      });
    });
    return current === l ? l.headers() : {};
  };
}
// Signing out releases the current lock first, while the cookie still holds (D9).
beforeSignOut.release = () => current?.release() ?? Promise.resolve();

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
  let stopped = false;
  /** When the last take or renew answered; a lock older than a duration has lapsed at the server. */
  let renewedAt = 0;
  /** Bumped by release and stop, so a take still on its way can tell it is no longer wanted. */
  let gen = 0;
  let inflight: Promise<LockEvent> | null = null;
  /** A take sent without a token got no answer (a lost connection or its timeout): it may
   * have landed, leaving a lock in your name under a token this tab never got. */
  let unanswered = false;

  const halt = () => {
    clearInterval(timer);
    timer = undefined;
  };
  const emit = (e: LockEvent) => {
    if (!stopped) o.on(e);
    return e;
  };
  const give = (t: string, keepalive = false): Promise<void> =>
    // A same-origin fetch, so a pagehide's release still carries the cookie; failures don't matter.
    fetch(url, { method: "DELETE", keepalive, credentials: "same-origin", redirect: "error", headers: { "tachyon-lock-token": t } }).then(
      () => {},
      () => {},
    );
  const lost = (by: Holder) => {
    token = null;
    halt();
    return emit({ kind: "taken", by });
  };
  /** What a take released or stopped on its way comes to: no lock, and nobody told. */
  const GONE: LockEvent = { kind: "refused" };

  const tick = () => {
    if (now() - lastActivity >= o.seconds * 1000) {
      halt();
      lapsed = true;
      emit({ kind: "lapsed" });
    } else if (shown && active && !inflight) {
      active = false;
      // A renew that fails outright tries again at the next tick.
      take().catch(() => {});
    }
  };

  async function post(g: number, takeOver?: boolean): Promise<{ lockToken: string; until: string }> {
    const json = { ...(token ? { lockToken: token } : {}), ...(takeOver ? { takeOver: true } : {}) };
    for (let tries = 0; ; tries++) {
      try {
        // Held over a re-sign-in as every other call is: a session that ended mid-edit renews
        // once the same person signs back in (D7).
        // Bounded, so a take that never answers fails as one that can't connect, and the
        // writes waiting on it (P36) go on.
        return await heldRequest("POST", url, { json, timeout: TAKE_TIMEOUT });
      } catch (e) {
        const busy = e instanceof ApiError && e.status === 503 && e.code === "busy";
        if (!busy || tries >= RETRIES || g !== gen) throw e;
        const wait = e.extra.retryAfter;
        await sleep((typeof wait === "number" ? wait : 1) * 1000);
        if (g !== gen) throw e;
      }
    }
  }

  async function run(takeOver?: boolean): Promise<LockEvent> {
    const sent = token;
    const g = gen;
    // Only the take straight after an unanswered one may read a lock in your name as its own (P37).
    const doubt = unanswered && !sent && !takeOver;
    unanswered = false;
    try {
      const r = await post(g, takeOver);
      if (g !== gen) {
        // Released or stopped meanwhile: whatever came back is nobody's.
        give(r.lockToken);
        return GONE;
      }
      // This tab lapsed (idle, or hidden), so a new token is just a new take. After a quiet
      // two thirds the row may expire on the renew's boundary; a real takeover in that window
      // is caught by the save's stale check [B8]. A clock that went back counts as lapsed.
      // Measured at the answer: a renew held over a re-sign-in may answer long after it left.
      const since = now() - renewedAt;
      const expired = lapsed || since < 0 || since >= (o.seconds * 2000) / 3;
      if (sent && !takeOver && !expired && r.lockToken !== sent) {
        // A lock this tab kept renewing was taken over and released: the form may be behind.
        give(r.lockToken);
        return lost(SOMEONE);
      }
      token = r.lockToken;
      lapsed = false;
      renewedAt = now();
      halt();
      timer = setInterval(tick, (o.seconds * 1000) / 3);
      return emit({ kind: "held", until: r.until });
    } catch (e) {
      if (!(e instanceof ApiError)) throw e;
      if (g !== gen) return GONE;
      const by = e.extra.lockedBy as Holder | undefined;
      // The unanswered take landed after all: the lock in your name is this tab's own, so it's
      // taken back without asking. Accepted gap: had your other tab opened it in the moments
      // between the two takes, it's taken from that tab silently, which is told as after
      // Edit here [B2], typing kept; telling the two apart needs the token never received.
      // Any later 409 naming you asks, as the dialog does.
      if (doubt && e.status === 409 && e.code === "locked" && by?.id === o.me) return run(true);
      if (e.status === 0 && !sent) unanswered = true;
      if (e.status === 409 && e.code === "locked") {
        token = null;
        halt();
        return emit({
          kind: "locked",
          by: by as Holder,
          lastActive: String(e.extra.lastActive),
          self: by?.id === o.me,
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
    }
  }

  /** One take at a time: a second plain take shares the first; a takeover waits for it. */
  function take(takeOver?: boolean): Promise<LockEvent> {
    if (inflight) return takeOver ? inflight.catch(() => {}).then(() => take(takeOver)) : inflight;
    const p = run(takeOver).finally(() => {
      if (inflight === p) inflight = null;
    });
    inflight = p;
    return p;
  }

  const lock: Lock = {
    take,
    activity() {
      lastActivity = now();
      active = true;
      if (lapsed && token) take().catch(() => {});
    },
    visible(v) {
      shown = v;
      if (!v) halt();
      // Only a lock this tab holds is taken again; a lost one waits for the person.
      else if (token) take().catch(() => {});
    },
    taken: (by) => void lost(by),
    release(keepalive = false) {
      gen++;
      unanswered = false;
      // A take after this one starts afresh, not on the one now given up.
      inflight = null;
      halt();
      const t = token;
      token = null;
      return t ? give(t, keepalive) : Promise.resolve();
    },
    headers: () => ({ "tachyon-if-not-locked": "true", ...(token ? { "tachyon-lock-token": token } : {}) }),
    // Only what's on its way now: a take started after it isn't waited for.
    idle: () => (inflight ?? Promise.resolve()).then(
      () => {},
      () => {},
    ),
    stop() {
      stopped = true;
      gen++;
      // A take after this one starts afresh, not on the one now given up.
      inflight = null;
      halt();
      if (current === lock) current = null;
    },
  };
  current = lock;
  return lock;
}
