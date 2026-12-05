import { request } from "#lib/api/client.ts";
import { ApiError } from "#lib/api/errors.ts";
import { checkMe, onMaybeSignedOut } from "#lib/api/watch.ts";
import { t } from "#lib/i18n/t.ts";

export type User = { id: string; email: string; role: string; name?: string } & Record<string, unknown>;
type Answer = boolean | "conditional";
type FieldAnswers = { read?: boolean; create?: boolean; update?: boolean };
type Entry = Record<string, Answer | undefined> & { fields?: Record<string, FieldAnswers> };
export type Access = {
  collections: Record<string, Entry>;
  globals: Record<string, Entry>;
  schemas: boolean;
  users: boolean;
};
export type SchemaEntry = { slug: string; kind?: string } & Record<string, unknown>;
export type Action = "create" | "update" | "delete" | "publish" | "readDrafts" | "read" | "readVersions";

/** Who is signed in, what they may do, and the schemas: the admin's only global state. */
export const session = $state({
  me: null as User | null,
  access: null as Access | null,
  schemas: [] as SchemaEntry[],
  setup: { needed: false, publicUrl: "" },
  /** The session died mid-way and the re-sign-in dialog is up. */
  expired: false,
  /** Who signed in in the dialog when it wasn't the same account. */
  otherUser: "",
});

let unwatch: (() => void) | undefined;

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
  const [access, schemas] = await Promise.all([
    request<Access>("GET", "/api/access"),
    request<{ docs: SchemaEntry[] }>("GET", "/api/admin/collections"),
  ]);
  Object.assign(session, { me, access, schemas: schemas.docs });
  // Watch only while signed in: the watcher's focus checks would call a signed-out tab dead.
  unwatch ??= onMaybeSignedOut(() => {
    if (session.me) session.expired = true;
  });
  return "ok";
}

function clear() {
  unwatch?.();
  unwatch = undefined;
  Object.assign(session, { me: null, access: null, schemas: [] });
}

/** `POST /api/auth/login`, then the session. "cookie" when the login worked but the browser
 * didn't keep the cookie, which happens over plain http away from localhost. */
export async function signIn(email: string, password: string): Promise<"ok" | "cookie"> {
  await request("POST", "/api/auth/login", { json: { email, password } });
  return (await loadSession()) === "ok" ? "ok" : "cookie";
}

/** Signs out and loads the sign-in page afresh, so nothing of the session stays in memory
 * and Back doesn't return to it. Throws any other error, such as the origin 403. */
export async function signOut(): Promise<void> {
  try {
    await request("POST", "/api/auth/logout");
  } catch (e) {
    if (!(e instanceof ApiError && e.status === 401)) throw e;
  }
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

/** The words for an error: the origin 403 gets its own, naming both addresses. */
export function errorText(e: unknown): string {
  if (!(e instanceof ApiError)) return t("errors.network");
  if (e.code === "origin") {
    return t("errors.origin", { publicUrl: session.setup.publicUrl, origin: location.origin });
  }
  return e.detail || e.title;
}

type Outcome = "same" | "other";
let waiting: ((o: Outcome) => void)[] = [];

function settle(o: Outcome) {
  const w = waiting;
  waiting = [];
  for (const resolve of w) resolve(o);
}

/** `request`, held over a re-sign-in when the session died under it. Sent again once only
 * if the same user signs back in; a write never runs under another account. */
export async function heldRequest<T>(...args: Parameters<typeof request>): Promise<T> {
  try {
    return await request<T>(...args);
  } catch (e) {
    if (!(e instanceof ApiError) || ![401, 403, 404].includes(e.status) || !session.me) throw e;
    // A dead cookie reads as signed out, not always as a 401: only `me` decides, and no
    // answer from it says nothing.
    if (!(await checkMe())) throw e;
    session.expired = true;
    const outcome = await new Promise<Outcome>((resolve) => waiting.push(resolve));
    if (outcome !== "same") throw new ApiError({ status: 401, title: t("session.dropped") });
    return request<T>(...args);
  }
}

/** The re-sign-in dialog's submit: signs in as the same email, then asks `me` who it is. */
export async function reSignIn(password: string): Promise<"same" | "other" | "cookie"> {
  const before = session.me;
  if (!before) throw new Error("nobody was signed in");
  await request("POST", "/api/auth/login", { json: { email: before.email, password } });
  const me = await fetchMe();
  if (!me) return "cookie";
  if (me.id !== before.id) {
    // Another tab signed in as someone else in between: drop what was held, then reload.
    session.otherUser = me.name || me.email;
    settle("other");
    return "other";
  }
  session.me = me;
  session.expired = false;
  settle("same");
  return "same";
}
