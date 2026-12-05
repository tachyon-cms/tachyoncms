import { t } from "#lib/i18n/t.ts";
import { labelOf } from "#lib/schema/labels.ts";
import type { Access, SchemaEntry } from "#lib/session.svelte.ts";

/** One sidebar link. A plain list, so later steps and plugins can add to it (D10). */
export type NavItem = { href: string; label: string; icon: string; group: string | null };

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
      href: `/admin/${global ? "globals" : "collections"}/${s.slug}/`,
      label: global ? singular : plural,
      icon: global ? "settings" : s.upload ? "media" : "collection",
      group: s.admin?.group || null,
    };
    if (item.group) named.push(item);
    else if (global) settings.push({ ...item, group: t("nav.settings") });
    else if (s.upload) media.push({ ...item, group: t("nav.media") });
    else top.push(item);
  }
  named.sort((a, b) => a.group!.localeCompare(b.group!) || a.label.localeCompare(b.label));
  return [...top, ...media, ...named, ...settings];
}
