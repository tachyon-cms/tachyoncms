// The roles client, the mirror of Abilities::covers (spec D9) and the words for abilities (D10, D11).
// fixtures/abilities-cover.json runs against both covers, so a change to one side fails until the other follows.
// C12: no addText at module top; shared code imports this file, so roles.json loads only through rolesText().
import { addText, t } from "#lib/i18n/t.ts";
import { dataFields } from "#lib/schema/data-fields.ts";
import { heldRequest, type Field, type SchemaEntry } from "#lib/session.svelte.ts";
import { trimWhiteSpace } from "#lib/users/whitespace.ts";

export type Abilities = { content: "read" | "own" | "all"; schemas: boolean; users: boolean };
/** A role as `GET /api/admin/roles` gives it; `holders` comes only to user managers (S15). */
export type Role = { slug: string; name: string; builtin: boolean; abilities: Abilities; holders?: number };
export type Me = { role: string; abilities: Abilities };

const RANK = { read: 0, own: 1, all: 2 };

/** Whether `a` includes everything `b` lets a role do. */
export const covers = (a: Abilities, b: Abilities): boolean => RANK[a.content] >= RANK[b.content] && (a.schemas || !b.schemas) && (a.users || !b.users);

/** Whether `me` may give role `r`, as the server's may_grant decides: an Admin any; others never admin, and only what they cover. */
export const grantable = (me: Me, r: Role): boolean => me.role === "admin" || (r.slug !== "admin" && covers(me.abilities, r.abilities));

/** Whether an account holding `target` is in `me`'s reach (D9). A role the list doesn't know is left to the server. */
export const inReach = (me: Me, target: Role | undefined): boolean => !target || grantable(me, target);

/** How many live Admins there are, when the list says (S15). */
export const adminCount = (roles: Role[]): number | undefined => roles.find((r) => r.slug === "admin")?.holders;

let text: Promise<void> | undefined;
/** Loads roles.json once. A failed load isn't kept, so the next call tries again. */
export const rolesText = (): Promise<void> =>
  (text ??= import("#lib/i18n/roles.json")
    .then((m) => addText(m.default))
    .catch((e: unknown) => {
      text = undefined;
      throw e;
    }));

// Every word below lives in roles.json: a screen awaits rolesText() before showing them.

/** A custom role's abilities in words, one key per piece: "Writes their own content; can't publish. Manages people." */
export function abilityWords(a: Abilities): string {
  const more = [a.schemas && t("roles.ability.schemas"), a.users && t("roles.ability.users")].filter((w) => w !== false);
  // "can't change anything" would be untrue beside an ability that changes something.
  const content =
    a.content === "read" && !more.length ? t("roles.ability.readOnly") : { read: t("roles.ability.read"), own: t("roles.ability.own"), all: t("roles.ability.all") }[a.content];
  return more.length ? `${[content, ...more].join(". ")}.` : content;
}

/** A role's words: a built-in's from its slug (D10), so the publishing part can be said; a custom one's from its abilities. */
export function roleWords(r: Role): string {
  const builtin: Record<string, string | undefined> = r.builtin
    ? { admin: t("roles.builtin.admin"), editor: t("roles.builtin.editor"), author: t("roles.builtin.author"), viewer: t("roles.builtin.viewer") }
    : {};
  return builtin[r.slug] ?? abilityWords(r.abilities);
}

/** A slug from a name: "Senior editor!" → "senior_editor", "2nd shift" → "role_2nd_shift". */
export function deriveSlug(name: string): string {
  const s = name
    .toLowerCase()
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_+|_+$/g, "");
  return (s && !/^[a-z]/.test(s) ? `role_${s}` : s).slice(0, 64).replace(/_+$/, "");
}

/** The server's role checks (roles.rs `check`), in its order. */
export function checkRole(slug: string, name: string): { path: "slug" | "name"; message: string }[] {
  const out: { path: "slug" | "name"; message: string }[] = [];
  if (slug.length > 64 || !/^[a-z][a-z0-9_]*$/.test(slug)) out.push({ path: "slug", message: t("roles.check.slug") });
  if (!trimWhiteSpace(name)) out.push({ path: "name", message: t("roles.check.name") });
  return out;
}

type Rule = unknown;
type Obj = Record<string, unknown>;

/** Whether a rule names `role`, alone or inside and/or, as the server's parse_rule reads it: a one-key object only. */
function names(rule: Rule, role: string): boolean {
  if (!rule || typeof rule !== "object") return false;
  const entries = Object.entries(rule as Obj);
  if (entries.length !== 1) return false;
  const [k, v] = entries[0]!;
  if (k === "role") return v === role || (Array.isArray(v) && v.includes(role));
  return (k === "and" || k === "or") && Array.isArray(v) && v.some((r) => names(r, role));
}

const fieldNames = (fields: Field[], role: string): boolean =>
  fields.some((f) => {
    const a = f.access as Obj | undefined;
    if (a && [a.read, a.create, a.update].some((r) => names(r, role))) return true;
    const blocks = Array.isArray(f.blocks) ? (f.blocks as { fields?: Field[] }[]) : [];
    const uploads = Object.values((f.upload as { collections?: Record<string, { fields?: Field[] }> } | undefined)?.collections ?? {});
    return [f.fields, ...blocks.map((b) => b.fields), ...uploads.map((u) => u.fields)].some((inner) => inner && fieldNames(inner, role));
  });

/** The first schema whose access rules name `role`, on it or on a field at any depth, as the server's named_roles finds them (D12). */
export function rulesNaming(schemas: SchemaEntry[], role: string): SchemaEntry | undefined {
  // The seven keys all_rules reads; anything else under access isn't a rule.
  const keys = ["read", "create", "update", "delete", "readDrafts", "readVersions", "publish"] as const;
  return schemas.find(({ schema }) => {
    const a = (schema.access ?? {}) as Obj;
    return keys.some((k) => names(a[k], role)) || fieldNames(dataFields(schema.fields), role);
  });
}

const path = (slug: string) => `/api/admin/roles/${encodeURIComponent(slug)}`;

export const listRoles = (signal?: AbortSignal): Promise<Role[]> => heldRequest<{ docs: Role[] }>("GET", "/api/admin/roles", { signal }).then((r) => r.docs);
// A `signal` aborts a write held for re-sign-in, so it isn't sent once its dialog has gone.
export const addRole = (role: { slug: string; name: string; abilities: Abilities }, signal?: AbortSignal): Promise<Role> =>
  heldRequest<Role>("POST", "/api/admin/roles", { json: role, signal });
export const changeRole = (slug: string, change: { name: string; abilities: Abilities }, signal?: AbortSignal): Promise<Role> =>
  heldRequest<Role>("PUT", path(slug), { json: change, signal });
export const deleteRole = (slug: string, signal?: AbortSignal): Promise<void> => heldRequest<void>("DELETE", path(slug), { signal });
