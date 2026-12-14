import { t } from "#lib/i18n/t.ts";
import { FOLDERS } from "#lib/list/folders.ts";
import { globalHref, listHref, navItems } from "#lib/nav.ts";
import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
import type { Access, Field, SchemaEntry } from "#lib/session.svelte.ts";

/** One row of the Content types screen (D4). `items` is `null` where there's nothing to count
 * (globals and blocks) and until a collection's count arrives. */
export type TypeRow = { slug: string; name: string; what: string; fields: number; items: number | null; usedIn?: number; pending?: { id: string; runAt: string } };

/** Whether `fields`, at any depth, holds a reference to the shared block `slug`. */
function names(fields: Field[], slug: string): boolean {
  return fields.some(
    (f) =>
      ((f.blocks ?? []) as Record<string, unknown>[]).some((b) => b.blockRef === slug || (Array.isArray(b.fields) && names(b.fields as Field[], slug))) ||
      names(f.fields ?? [], slug) ||
      (f.tabs ?? []).some((tab) => names(tab.fields ?? [], slug)),
  );
}

/** Each blocks or rich text field under `fields` offering `slug`, with its data path. */
function places(fields: Field[], slug: string, prefix = ""): [string, Field][] {
  return fields.flatMap((f): [string, Field][] => {
    const path = f.name ? `${prefix}${f.name}` : prefix.replace(/\.$/, "");
    const at = f.name ? `${path}.` : prefix;
    const blocks = (Array.isArray(f.blocks) ? f.blocks : []) as { blockRef?: string; fields?: Field[] }[];
    return [
      ...(blocks.some((b) => b.blockRef === slug) ? [[path, f] as [string, Field]] : []),
      ...places(f.fields ?? [], slug, at),
      ...(f.tabs ?? []).flatMap((tab) => places(tab.fields ?? [], slug, tab.name ? `${prefix}${tab.name}.` : prefix)),
      ...blocks.flatMap((b) => places(b.fields ?? [], slug, at)),
    ];
  });
}

/** Where the shared block `slug` is used, once per place: the type's slug and name, the field. */
export function blockUses(world: SchemaEntry[], slug: string): { key: string; slug: string; name: string; field: string }[] {
  return world
    .filter((e) => e.schema.slug !== slug)
    .flatMap((e) => {
      const type = labelOf(e.schema);
      const name = e.schema.kind === "global" || e.schema.kind === "block" ? type.singular : type.plural;
      return places(e.schema.fields, slug).map(([path, f]) => ({ key: `${e.schema.slug}:${path}`, slug: e.schema.slug, name, field: fieldLabel(f) }));
    })
    .filter((u, i, all) => all.findIndex((x) => x.key === u.key) === i);
}

/** The rows: collections and globals in the sidebar's order (R21), then those it leaves out
 * (hidden ones) A-Z, then shared blocks A-Z, then `users`. `folders` stays out of the builder (R7). */
export function typeRows(schemas: SchemaEntry[], access: Access): TypeRow[] {
  const order = navItems(schemas, access).map((i) => i.href);
  const row = ({ schema: s, builtin, pendingJob }: SchemaEntry): TypeRow => {
    const block = s.kind === "block";
    const usedIn = block ? schemas.filter((e) => e.schema.slug !== s.slug && names(e.schema.fields, s.slug)).length : undefined;
    const what = builtin
      ? t("types.what.builtin")
      : block
        ? t("types.what.block", { n: usedIn ?? 0 })
        : s.kind === "global"
          ? t("types.what.global")
          : s.upload
            ? t("types.what.upload")
            : t("types.what.collection");
    const { singular, plural } = labelOf(s);
    return {
      slug: s.slug,
      name: s.kind === "global" || block ? singular : plural,
      what,
      fields: s.fields.length,
      items: null,
      ...(block ? { usedIn } : {}),
      ...(pendingJob ? { pending: { id: pendingJob.id, runAt: pendingJob.runAt } } : {}),
    };
  };
  const az = (a: TypeRow, b: TypeRow) => a.name.localeCompare(b.name);
  const place = (e: SchemaEntry) => order.indexOf(e.schema.kind === "global" ? globalHref(e.schema.slug) : listHref(e.schema.slug));
  const own = schemas.filter((e) => !e.builtin && e.schema.kind !== "block");
  const listed = own.filter((e) => place(e) >= 0).sort((a, b) => place(a) - place(b));
  const rest = own.filter((e) => place(e) < 0);
  return [
    ...listed.map(row),
    ...rest.map(row).sort(az),
    ...schemas.filter((e) => e.schema.kind === "block").map(row).sort(az),
    ...schemas.filter((e) => e.builtin && e.schema.slug !== FOLDERS).map(row),
  ];
}

/** Runs `fn` over `items`, at most `n` at a time. */
export async function eachLimited<T>(items: T[], n: number, fn: (t: T) => Promise<void>): Promise<void> {
  const queue = [...items];
  const worker = async () => {
    while (queue.length) await fn(queue.shift() as T);
  };
  await Promise.all(Array.from({ length: Math.min(n, queue.length) }, worker));
}
