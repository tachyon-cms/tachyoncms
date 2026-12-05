import type { Field } from "#lib/session.svelte.ts";

type BlockDef = { slug?: string; fields?: Field[] } & Record<string, unknown>;
type Upload = { collections?: Record<string, { fields?: Field[] }> };

/** The fields as stored data sees them, as the server's `data_fields` does: rows, collapsibles
 * and unnamed tabs dissolve into their parent, and named tabs become groups, at every level.
 * Shared blocks (`{blockRef}`) are left as references. */
export function dataFields(fields: Field[]): Field[] {
  return fields.flatMap((f): Field[] => {
    switch (f.type) {
      case "row":
      case "collapsible":
        return dataFields(f.fields ?? []);
      case "tabs":
        return (f.tabs ?? []).flatMap((tab) =>
          tab.name ? [{ name: tab.name, label: tab.label, type: "group", fields: dataFields(tab.fields) }] : dataFields(tab.fields),
        );
      case "group":
      case "array":
        return [{ ...f, fields: dataFields(f.fields ?? []) }];
      case "blocks":
      case "richText": {
        const out: Field = { ...f };
        if (Array.isArray(f.blocks))
          out.blocks = (f.blocks as BlockDef[]).map((b) => (b.fields ? { ...b, fields: dataFields(b.fields) } : b));
        const upload = f.upload as Upload | undefined;
        if (upload?.collections)
          out.upload = {
            ...upload,
            collections: Object.fromEntries(
              Object.entries(upload.collections).map(([c, n]) => [c, { ...n, fields: dataFields(n.fields ?? []) }]),
            ),
          };
        return [out];
      }
      default:
        return [f];
    }
  });
}
