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

/** A collection's or global's names: its `labels`, else its slug as words (D8). The server fills
 * in missing labels, a collection's singular made from its slug (`notes` reads "Note"), so the
 * slug is only a stand-in where no server answer is to hand: a template, an unreadable target. */
export function labelOf(schema: Pick<Schema, "slug" | "labels">): { singular: string; plural: string } {
  const { singular, plural } = schema.labels ?? {};
  return { singular: singular ?? plural ?? humanise(schema.slug), plural: plural ?? singular ?? humanise(schema.slug) };
}

/** A field's label: its `label`, else its name as words. */
export const fieldLabel = (field: { name?: string; label?: string }): string => field.label ?? humanise(field.name ?? "");
