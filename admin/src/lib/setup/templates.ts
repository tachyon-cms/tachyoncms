import type { Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { taken } from "./starter.ts";
import blog from "./blog.json";
import business from "./business.json";
import docs from "./docs.json";

// Imported only by dynamic import(), so no route carries the three files until one is wanted.

/** A starter template: its schemas in `tachyon schema export` format, each after what it links to. */
export type Template = { id: "blog" | "business" | "docs"; entries: Schema[] };

export const TEMPLATES: Template[] = [
  { id: "blog", entries: blog.collections as Schema[] },
  { id: "business", entries: business.collections as Schema[] },
  { id: "docs", entries: docs.collections as Schema[] },
];

/** The template's slugs the install already has, sorted: any one refuses the whole template (R23). */
export const clashes = (t: Template, schemas: SchemaEntry[]): string[] =>
  taken(t.entries, schemas);
