import type { Schema } from "#lib/session.svelte.ts";

/** A name as words: `blog-posts`, `site_name` and `seoTitle` read "Blog posts", "Site name"
 * and "Seo title". */
export function humanise(name: string): string {
  const words = name
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/[-_\s]+/g, " ")
    .trim()
    .toLowerCase();
  return words.charAt(0).toUpperCase() + words.slice(1);
}

/** A collection's or global's names: its `labels`, else its slug as words. */
export function labelOf(schema: Pick<Schema, "slug" | "labels">): { singular: string; plural: string } {
  const plural = humanise(schema.slug);
  // shortcut: English plurals in -s and -ies only; a schema says anything else with `labels`.
  const singular = plural.replace(/ies$/, "y").replace(/([^s])s$/, "$1");
  return { singular: schema.labels?.singular ?? singular, plural: schema.labels?.plural ?? plural };
}

/** A field's label: its `label`, else its name as words. */
export const fieldLabel = (field: { name?: string; label?: string }): string => field.label ?? humanise(field.name ?? "");
