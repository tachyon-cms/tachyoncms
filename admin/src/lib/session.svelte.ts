import { blockWrites, onFailure, request } from "#lib/api/client.ts";
import { ApiError, networkError } from "#lib/api/errors.ts";
import type { JobState } from "#lib/api/jobs.ts";
import { checkMe, type MeSummary, onMe, wasRead } from "#lib/api/watch.ts";
import { canonicalJson } from "#lib/form/canonical.ts";
import { t } from "#lib/i18n/t.ts";
import { navItems } from "#lib/nav.ts";
import { humanise } from "#lib/schema/labels.ts";
import type { Abilities } from "#lib/users/roles.ts";

export type User = { id: string; email: string; role: string; name?: string; abilities?: Abilities } & Record<string, unknown>;
type Answer = boolean | "conditional";
type FieldAnswers = { read?: boolean; create?: boolean; update?: boolean };
type Entry = Record<string, Answer | undefined> & { fields?: Record<string, FieldAnswers> };
export type Access = {
  collections: Record<string, Entry>;
  globals: Record<string, Entry>;
  schemas: boolean;
  users: boolean;
};
export type Field = {
  name?: string;
  type: string;
  label?: string;
  fields?: Field[];
  tabs?: { name?: string; label?: string; fields: Field[] }[];
} & Record<string, unknown>;
/** A collection, global or shared block as `GET /api/admin/collections` gives its schema. */
export type Schema = {
  slug: string;
  kind?: "collection" | "global" | "block";
  labels?: { singular?: string; plural?: string };
  admin?: {
    useAsTitle?: string;
    group?: string;
    hidden?: boolean;
    description?: string;
    defaultColumns?: string[];
    listSearchableFields?: string[];
    pagination?: { defaultLimit?: number; limits?: number[] };
  } & Record<string, unknown>;
  fields: Field[];
  upload?: unknown;
  versions?: { drafts?: unknown } & Record<string, unknown>;
  /** Absent means on; `{ duration }` is whole seconds, 60 to 86400 (P7). */
  lockDocuments?: boolean | { duration: number };
} & Record<string, unknown>;
/** One entry of that list: the schema, and what the server works out beside it (S2). */
export type SchemaEntry = {
  id: string;
  schemaVersion: number;
  schema: Schema;
  builtin: boolean;
  dataOnly: Field[];
  /** The change queued or running on this schema, for Schemas holders; the builder holds it read-only till it ends. */
  pendingJob?: { id: string; kind: string; state: JobState; runAt: string };
  /** On a save's answer only: the change saved, but its indexes are still to come. */
  indexesPending?: boolean;
};
export type Action = "create" | "update" | "delete" | "publish" | "readDrafts" | "read" | "readVersions";

/** Who is signed in, what they may do, and the schemas: the admin's only global state. */
export const session = $state({
  me: null as User | null,
  access: null as Access | null,
  schemas: [] as SchemaEntry[],
  setup: { needed: false, publicUrl: "" },
  /** The session died mid-way and the re-sign-in dialog is up. */
  expired: false,
  /** Another account took over this tab; writes are blocked until it reloads. */
  switched: false,
  /** That account's name, once known. */
  otherUser: "",
  /** The schemas changed on the server since they were loaded; only a reload fetches them. */
  modelChanged: false,
  /** The admin was rebuilt since this page loaded, so code it hasn't fetched yet is gone. */
  appUpdated: false,
  /** Your role, or what it can do, changed since the session loaded; access is reloaded (D19). */
  accessNotice: null as { role: string } | "abilities" | null,
});

// The schemas are read once per page load (D8), so these answers mean they're out of date.
onFailure((e, path) => {
  const unknownField = e.status === 422 && e.errors.some((x) => x.message.startsWith("unknown field"));
  const m = /^\/api\/(globals\/)?([^/?]+)\/?(?:\?|$)/.exec(path);
  const href = m && `/admin/${m[1] ? "globals" : "collections"}/${m[2]}/`;
  const gone = e.status === 404 && navItems(session.schemas, session.access).some((i) => i.href === href);
  if (unknownField || gone) session.modelChanged = true;
});

let unwatch: (() => void) | undefined;
let channel: BroadcastChannel | undefined;
// Module-level, not reactive: once set, nothing undoes it but a reload.
let switched = false;

/** Tells this browser's other admin tabs that who is signed in changed, so they ask `me` now
 * instead of on their next focus. */
function announce() {
  channel?.postMessage("changed");
}

/** Tells this browser's other admin tabs that the content model changed, so they show the
 * model-changed banner. */
export function announceSchemas(): void {
  channel?.postMessage("schemas");
}

/** What `me` said after a hint, a focus or another tab's sign-in or sign-out. */
function onAnswer(id: string | null, me?: MeSummary) {
  if (!session.me || switched) return;
  if (id === session.me.id) meSeq++;
  if (id === null) session.expired = true;
  else if (id !== session.me.id) switchedAway();
  else if (me && accessChanged(session.me, me))
    void refreshAccess().catch(() => {}); // A failed reload leaves the old access; the server still refuses.
  // A new email or name (yours, saved here or elsewhere) just follows: nothing to reload or say.
  else if (me && (me.email !== session.me.email || me.name !== session.me.name)) session.me = { ...session.me, email: me.email ?? session.me.email, name: me.name };
}

// Every key of Abilities, so one added later can't be left out of the compare.
const abilityKeys = Object.keys({ content: 0, schemas: 0, users: 0 } satisfies Record<keyof Abilities, 0>) as (keyof Abilities)[];
const accessChanged = (a: Pick<User, "role" | "abilities">, b: Pick<User, "role" | "abilities">) =>
  a.role !== b.role || abilityKeys.some((k) => a.abilities?.[k] !== b.abilities?.[k]);

// Bumped by each access reload, so only the latest one's answers are applied.
let reloads = 0;
// Bumped by each `me` answer the watcher hears for this user: a reload's `me` read before it
// is older, so it mustn't put back the email or name that answer brought.
let meSeq = 0;

/** Reloads the session, then says what changed about your role. Steps 8 and 9 call it after
 * their own changes. A dead session opens the re-sign-in dialog rather than clearing what's held. */
export async function refreshAccess(): Promise<void> {
  const n = ++reloads;
  const seq = meSeq;
  const before = session.me;
  const me = await fetchMe();
  if (!before || switched || n !== reloads) return;
  if (!me) session.expired = true;
  else if (me.id !== before.id) switchedAway(me);
  else await reload(before, me, seq);
}

/** Loads access and schemas for `me`, then says how its role differs from `before`'s. The
 * schemas are pruned to what the role can read, so they change with it; the role banner says
 * so, not the model-changed one. */
async function reload(before: User, me: User, seq = meSeq) {
  const n = ++reloads;
  const [access, schemas] = await fetchAccess();
  if (switched || n !== reloads) return;
  // An entry or answer that reads the same keeps its object, so nothing that reads it runs again.
  const old = new Map(session.schemas.map((e) => [canonicalJson(e), e]));
  const next = schemas.docs.map((e) => old.get(canonicalJson(e)) ?? e);
  if (next.length !== session.schemas.length || next.some((e, i) => e !== session.schemas[i])) session.schemas = next;
  if (canonicalJson(access) !== canonicalJson(session.access)) session.access = access;
  // A newer answer's email and name win over this older `me`'s.
  session.me = seq === meSeq || !session.me ? me : { ...me, email: session.me.email, name: session.me.name };
  if (me.role !== before.role) {
    const role = await roleName(me.role);
    // A later answer may have changed the role again; that one says so itself.
    if (!switched && session.me?.role === me.role) session.accessNotice = { role };
  } else if (accessChanged(before, me)) session.accessNotice = "abilities";
}

/** The role's name as the roles list gives it, which every signed-in account may read; its slug
 * in words when the list can't be read. */
async function roleName(slug: string): Promise<string> {
  try {
    const { docs } = await request<{ docs: { slug: string; name: string }[] }>("GET", "/api/admin/roles");
    return docs.find((r) => r.slug === slug)?.name ?? humanise(slug);
  } catch {
    return humanise(slug);
  }
}

/** Another account is signed in now: block writes at once, drop what's held, then say who. */
function switchedAway(other?: User) {
  if (!switched) {
    switched = true;
    blockWrites();
  }
  Object.assign(session, { switched: true, expired: true });
  settle("other");
  if (other) session.otherUser = other.name || other.email;
  else
    void fetchMe()
      .then((u) => u && (session.otherUser = u.name || u.email))
      .catch(() => {});
}

/** `GET /api/setup`: whether the first Admin is still to be made, and the server's own address. */
export async function loadSetup(): Promise<void> {
  const s = await request<{ needed: boolean; publicUrl: string }>("GET", "/api/setup");
  session.setup = { needed: s.needed, publicUrl: s.publicUrl };
}

/** The signed-in user, or null when `me` says 401. */
async function fetchMe(): Promise<User | null> {
  try {
    return await request<User>("GET", "/api/auth/me");
  } catch (e) {
    if (e instanceof ApiError && e.status === 401) return null;
    throw e;
  }
}

/** Loads `me`, then access and schemas. Signed out, nothing else is fetched: a signed-out
 * `/api/access` answers 200 with the public view, which would look like a session. */
export async function loadSession(): Promise<"signed-out" | "ok"> {
  const me = await fetchMe();
  if (!me) {
    clear();
    return "signed-out";
  }
  await loadFor(me);
  return "ok";
}

const fetchAccess = () =>
  Promise.all([request<Access>("GET", "/api/access"), request<{ docs: SchemaEntry[] }>("GET", "/api/admin/collections")]);

/** Access and schemas for a signed-in `me`, then the watchers. */
async function loadFor(me: User) {
  const [access, schemas] = await fetchAccess();
  Object.assign(session, { me, access, schemas: schemas.docs });
  // Watch only while signed in: the watcher's focus checks would call a signed-out tab dead.
  unwatch ??= onMe(onAnswer);
  if (!channel && typeof BroadcastChannel !== "undefined") {
    channel = new BroadcastChannel("tachyon-session");
    // "schemas": another tab saved a content type; anything else: who is signed in changed.
    channel.onmessage = (e) => (e.data === "schemas" ? (session.modelChanged = true) : void checkMe());
  }
}

function clear() {
  unwatch?.();
  unwatch = undefined;
  channel?.close();
  channel = undefined;
  Object.assign(session, { me: null, access: null, schemas: [] });
}

/** `POST /api/auth/login`, then the session. "cookie" when the login worked but the browser
 * didn't keep the cookie, which happens over plain http away from localhost. */
export async function signIn(email: string, password: string): Promise<"ok" | "cookie"> {
  await request("POST", "/api/auth/login", { json: { email, password } });
  if ((await loadSession()) !== "ok") return "cookie";
  announce();
  return "ok";
}

/** What runs before the sign-out request, while the cookie still holds: the open document's
 * lock release, set by lib/locks/lock.ts, which this module can't import back; and the edit
 * screen's re-take, should the sign-out fail. */
export const beforeSignOut: { release?: () => Promise<void>; retake?: () => void } = {};

/** Signs out and loads the sign-in page afresh, so nothing of the session stays in memory
 * and Back doesn't return to it. Throws any other error, such as the origin 403. */
export async function signOut(): Promise<void> {
  await beforeSignOut.release?.();
  try {
    await request("POST", "/api/auth/logout");
  } catch (e) {
    if (!(e instanceof ApiError && e.status === 401)) {
      // Still signed in, on the same screen: the lock given up above is taken again (edit screen).
      beforeSignOut.retake?.();
      throw e;
    }
  }
  announce();
  location.replace("/admin/sign-in/");
}

const entry = (slug: string) => session.access?.collections[slug] ?? session.access?.globals[slug];

/** Whether the user may `action` in `slug`. "conditional" counts as yes; the document's own
 * answer settles it on the edit screen. */
export function can(slug: string, action: Action): boolean {
  const a = entry(slug)?.[action];
  return a === true || a === "conditional";
}

/** What the user may do with one field. A field missing from the answer allows nothing. */
export function fieldAccess(slug: string, path: string): Required<FieldAnswers> {
  const f = entry(slug)?.fields?.[path];
  return { read: f?.read === true, create: f?.create === true, update: f?.update === true };
}

/** An error as the admin shows it: its words, and the request ID a bug report can quote. */
export type Problem = { text: string; requestId?: string };

/** The words for an error: the origin 403 gets its own, naming both addresses. */
export function errorText(e: unknown): Problem {
  if (!(e instanceof ApiError)) return { text: t("errors.network") };
  const text =
    e.code === "origin"
      ? t("errors.origin", { publicUrl: session.setup.publicUrl, origin: location.origin })
      : e.detail || e.title;
  return { text, requestId: e.requestId };
}

type Outcome = "same" | "other";
let waiting: ((o: Outcome) => void)[] = [];

function settle(o: Outcome) {
  const w = waiting;
  waiting = [];
  for (const resolve of w) resolve(o);
}

const dropped = () => new ApiError({ status: 401, title: t("session.dropped") });

const aborted = () => new DOMException("The request was cancelled.", "AbortError");

/** `send`, held over a re-sign-in when the session died under it, and sent again once only
 * if the same user signs back in; a write never runs under another account. `path` is
 * what it calls, for the hints a refusal gives; `onHold` hears that it's waiting; an
 * abort while it waits rejects at once and nothing is sent again. */
export async function held<T>(
  send: () => Promise<T>,
  path: string,
  { signal, onHold }: { signal?: AbortSignal; onHold?: () => void } = {},
): Promise<T> {
  try {
    return await send();
  } catch (e) {
    if (!(e instanceof ApiError) || !session.me || switched) throw e;
    // The same hints the watcher takes (D7); only `me`'s answer decides.
    const hint = e.status === 401 || ((e.status === 403 || e.status === 404) && wasRead(path));
    if (!hint) throw e;
    const id = await checkMe();
    if (id === undefined || id === session.me.id) throw e;
    if (id !== null) throw dropped(); // the listener has switched the tab away
    for (;;) {
      if (signal?.aborted) throw aborted();
      session.expired = true;
      onHold?.();
      const outcome = await new Promise<Outcome | "aborted">((resolve) => {
        const heard = (o: Outcome) => {
          signal?.removeEventListener("abort", stop);
          resolve(o);
        };
        const stop = () => {
          waiting = waiting.filter((w) => w !== heard);
          resolve("aborted");
        };
        signal?.addEventListener("abort", stop, { once: true });
        waiting.push(heard);
      });
      if (outcome === "aborted") throw aborted();
      if (outcome !== "same") throw dropped();
      // Once more right before sending: another tab may have signed in since the dialog.
      const now = await checkMe();
      if (now === session.me?.id) return send();
      if (now === undefined) throw networkError();
      if (now !== null) throw dropped();
    }
  }
}

/** `request`, held over a re-sign-in (`held`). */
export const heldRequest = <T>(...args: Parameters<typeof request>): Promise<T> =>
  held(() => request<T>(...args), args[1], { signal: args[2]?.signal });

/** The re-sign-in dialog's submit: signs in as what's typed, then asks `me` who it is. Only the
 * same id releases what's held, so another account's email can't send it. */
export async function reSignIn(email: string, password: string): Promise<"same" | "other" | "cookie"> {
  const before = session.me;
  if (!before) throw new Error("nobody was signed in");
  await request("POST", "/api/auth/login", { json: { email, password } });
  const me = await fetchMe();
  if (!me) return "cookie";
  if (me.id !== before.id) {
    // Another account: typed in the dialog, or another tab signed in as someone else in between.
    switchedAway(me);
    return "other";
  }
  // The role may have changed while the session was dead: reload before the held writes go.
  // On a failed reload `before` stays, so the next check still sees the change and retries.
  if (accessChanged(before, me)) await reload(before, me).catch(() => {});
  else session.me = me;
  session.expired = false;
  announce();
  settle("same");
  return "same";
}
