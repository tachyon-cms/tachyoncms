import { resolve } from "$app/paths";
import type { ResolvedPathname } from "$app/types";
import { t } from "#lib/i18n/t.ts";
import { labelOf } from "#lib/schema/labels.ts";
import type { Access, SchemaEntry } from "#lib/session.svelte.ts";

/** A collection's list (D11), with its query string (`listUrl`) when given. */
export const listHref = (slug: string, query: "" | `?${string}` = ""): ResolvedPathname =>
  // The pathname form, as the route id form drops the trailing slash every admin path has.
  resolve(`collections/${encodeURIComponent(slug)}/${query}`);

/** A document's edit screen; `"new"` is the create screen. */
export const docHref = (slug: string, id: string): ResolvedPathname => {
  if (id === "." || id === "..") throw new Error(`not a document id: ${id}`);
  return resolve(`collections/${encodeURIComponent(slug)}/${encodeURIComponent(id)}/`);
};

/** A link under the admin's base to a route a later step adds. `resolve()` types only routes
 * that exist, so this one place casts; the lint rule still checks every other `href`.
 * shortcut: once the global routes exist, call resolve() with their ids. */
export function adminHref(...segments: string[]): ResolvedPathname {
  // Each segment encoded, so a `/` or `?` in one can't leave it. URLs read `.` and `..` (even
  // percent-encoded) as steps up the path, so those are refused outright.
  if (segments.some((s) => s === "" || s === "." || s === "..")) {
    throw new Error(`not a path segment: ${segments.join("/")}`);
  }
  return `${resolve("/")}${segments.map((s) => `${encodeURIComponent(s)}/`).join("")}` as ResolvedPathname;
}

/** One sidebar link. A plain list, so later steps and plugins can add to it (D10). */
export type NavItem = { href: ResolvedPathname; label: string; icon: string; group: string | null };

/** The sidebar's collections and globals (R21): ungrouped collections in the schema list's
 * order, upload collections under "Media", each named group A-Z with its items A-Z, then
 * ungrouped globals under "Settings". Left out: whatever `access` doesn't list,
 * `admin.hidden`, shared blocks and the built-in collections. */
export function navItems(schemas: SchemaEntry[], access: Access | null): NavItem[] {
  const top: NavItem[] = [];
  const media: NavItem[] = [];
  const named: NavItem[] = [];
  const settings: NavItem[] = [];
  for (const { schema: s, builtin } of schemas) {
    const global = s.kind === "global";
    const listed = (global ? access?.globals : access?.collections)?.[s.slug];
    if (builtin || s.kind === "block" || s.admin?.hidden || !listed) continue;
    const { singular, plural } = labelOf(s);
    const item: NavItem = {
      href: global ? adminHref("globals", s.slug) : listHref(s.slug),
      label: global ? singular : plural,
      icon: global ? "settings" : s.upload ? "media" : "collection",
      group: s.admin?.group || null,
    };
    // A group named like a built-in heading joins that section, so no heading shows twice.
    const group = s.admin?.group;
    if (group === t("nav.settings") || (!group && global)) settings.push({ ...item, group: t("nav.settings") });
    else if (group === t("nav.media") || (!group && s.upload)) media.push({ ...item, group: t("nav.media") });
    else if (group) named.push(item);
    else top.push(item);
  }
  named.sort((a, b) => a.group!.localeCompare(b.group!) || a.label.localeCompare(b.label));
  return [...top, ...media, ...named, ...settings];
}
