import { resolve } from "$app/paths";
import type { ResolvedPathname } from "$app/types";
import { t } from "#lib/i18n/t.ts";
import { labelOf } from "#lib/schema/labels.ts";
import type { Access, SchemaEntry } from "#lib/session.svelte.ts";

/** A collection's list (D11), with its query string (`listUrl`) when given. */
export const listHref = (slug: string, query: "" | `?${string}` = ""): ResolvedPathname =>
  // The pathname form, as the route id form drops the trailing slash every admin path has.
  resolve(`collections/${encodeURIComponent(slug)}/${query}`);

/** A collection's Trash tab (D1). */
export const trashHref = (slug: string): ResolvedPathname => listHref(slug, "?status=trash");

/** A document's edit screen; `"new"` is the create screen. */
export const docHref = (slug: string, id: string): ResolvedPathname => {
  if (id === "." || id === "..") throw new Error(`not a document id: ${id}`);
  return resolve(`collections/${encodeURIComponent(slug)}/${encodeURIComponent(id)}/`);
};

/** A trashed document, read only (D1). The static `trash` segment beats `[id]` in the router. */
export const trashedHref = (slug: string, id: string): ResolvedPathname => {
  if (id === "." || id === "..") throw new Error(`not a document id: ${id}`);
  return resolve(`collections/${encodeURIComponent(slug)}/trash/${encodeURIComponent(id)}/`);
};

/** A document's History (D3), or a global's without `id`. */
export const historyHref = (slug: string, id?: string): ResolvedPathname => {
  if (id === undefined) {
    if (slug === "." || slug === "..") throw new Error(`not a global: ${slug}`);
    return resolve(`globals/${encodeURIComponent(slug)}/history/`);
  }
  if (id === "." || id === "..") throw new Error(`not a document id: ${id}`);
  return resolve(`collections/${encodeURIComponent(slug)}/${encodeURIComponent(id)}/history/`);
};

/** A global's edit screen. */
export const globalHref = (slug: string): ResolvedPathname => {
  // URLs read `.` and `..` (even percent-encoded) as steps up the path.
  if (slug === "." || slug === "..") throw new Error(`not a global: ${slug}`);
  return resolve(`globals/${encodeURIComponent(slug)}/`);
};

/** Your account (D13), on its Profile tab or on `tab`. Each other tab gains its `tab` value here
 * with its route: `resolve` only takes paths that exist, and nothing links to a screen still to come. */
export const accountHref = (tab?: "security" | "keys"): ResolvedPathname => (tab ? resolve(`account/${tab}/`) : resolve("account/"));

/** The users list (D2, U1): the users collection's own list. */
export const usersHref = (): ResolvedPathname => listHref("users");
/** Roles (D10), under Settings. */
export const rolesHref = (): ResolvedPathname => resolve("settings/roles/");

/** Tools › Jobs (spec D2), on its Failed view with `"failed"`. */
export const jobsHref = (view?: "failed"): ResolvedPathname => (view ? resolve("tools/jobs/?state=failed") : resolve("tools/jobs/"));

/** The Content types list (D4). */
export const typesHref = (): ResolvedPathname => resolve("content-types/");
/** The Content types screen with its template dialog open (D4). */
export const templatesHref = (): ResolvedPathname => resolve("content-types/?template");

/** The create screen for a new content type of `kind` (D15). Like `builderHref`, a path with
 * a query string: compare it with `pathname + search`, never with a pathname alone. */
export const newTypeHref = (kind: "collection" | "global" | "block", tab?: "fields" | "settings" | "view"): ResolvedPathname =>
  resolve(`content-types/new/?kind=${kind}${tab ? `&tab=${tab}` : ""}`);

/** An existing content type's builder (D5), under `edit/` so a type called `new` can't
 * shadow the create screen. `field` is a data path in the draft (`seo.metaTitle`). */
export const builderHref = (slug: string, q: { tab?: "fields" | "settings" | "view"; field?: string } = {}): ResolvedPathname => {
  if (slug === "." || slug === "..") throw new Error(`not a content type: ${slug}`);
  const query = new URLSearchParams(Object.entries(q).filter((e): e is [string, string] => !!e[1])).toString();
  const search: "" | `?${string}` = query ? `?${query}` : "";
  return resolve(`content-types/edit/${encodeURIComponent(slug)}/${search}`);
};

/** One sidebar link. A plain list, so later steps and plugins can add to it (D10). */
export type NavItem = { href: ResolvedPathname; label: string; icon: string; group: string | null };

/** The sidebar's collections and globals (R21): ungrouped collections in the schema list's
 * order, upload collections under "Media", each named group A-Z with its items A-Z, then
 * ungrouped globals under "Settings", then Roles there for whoever holds the users ability (D2),
 * then Jobs under "Tools" for them too (spec D1). Left out: whatever `access` doesn't list,
 * `admin.hidden`, shared blocks and the built-in collections. Last, in a section with no
 * heading (R16), Users for whoever holds the users ability (U1) and Content types for whoever
 * holds the Schemas ability. */
export function navItems(schemas: SchemaEntry[], access: Access | null): NavItem[] {
  const top: NavItem[] = [];
  const media: NavItem[] = [];
  const named: NavItem[] = [];
  const settings: NavItem[] = [];
  const tools: NavItem[] = [];
  for (const { schema: s, builtin } of schemas) {
    const global = s.kind === "global";
    const listed = (global ? access?.globals : access?.collections)?.[s.slug];
    if (builtin || s.kind === "block" || s.admin?.hidden || !listed) continue;
    const { singular, plural } = labelOf(s);
    const item: NavItem = {
      href: global ? globalHref(s.slug) : listHref(s.slug),
      label: global ? singular : plural,
      icon: global ? "settings" : s.upload ? "media" : "collection",
      group: s.admin?.group || null,
    };
    // A group named like a built-in heading joins that section, so no heading shows twice.
    const group = s.admin?.group;
    if (group === t("nav.settings") || (!group && global)) settings.push({ ...item, group: t("nav.settings") });
    else if (group === t("nav.media") || (!group && s.upload)) media.push({ ...item, group: t("nav.media") });
    else if (group === t("nav.tools")) tools.push(item);
    else if (group) named.push(item);
    else top.push(item);
  }
  if (access?.users) settings.push({ href: rolesHref(), label: t("nav.roles"), icon: "key", group: t("nav.settings") });
  named.sort((a, b) => a.group!.localeCompare(b.group!) || a.label.localeCompare(b.label));
  if (access?.users) tools.push({ href: jobsHref(), label: t("nav.jobs"), icon: "clock", group: t("nav.tools") });
  const last: NavItem[] = [];
  if (access?.users) last.push({ href: usersHref(), label: t("nav.users"), icon: "users", group: "" });
  if (access?.schemas) last.push({ href: typesHref(), label: t("nav.contentTypes"), icon: "blocks", group: "" });
  return [...top, ...media, ...named, ...settings, ...tools, ...last];
}
