import type { JSONContent } from "@tiptap/core";
import { canonicalJson } from "#lib/form/canonical.ts";
import { type LinkCache, richTextToWritable } from "#lib/form/values.ts";
import type { Field } from "#lib/session.svelte.ts";

/** Rich text as the server stores it (`crates/tachyon-core/src/richtext`). */
export type StoredDoc = JSONContent;

type Attrs = Record<string, unknown>;

/** The attributes the server takes on each node (`node_spec`); every other one is the editor's. */
const ATTRS: Record<string, string[]> = {
  heading: ["level"],
  orderedList: ["start"],
  taskItem: ["checked"],
  codeBlock: ["language"],
  tableCell: ["colspan", "rowspan", "colwidth"],
  tableHeader: ["colspan", "rowspan", "colwidth"],
  relationship: ["relationTo", "value"],
  upload: ["relationTo", "value", "fields"],
  block: ["blockType", "id", "fields"],
};

/** Attributes the server reads as absent when they hold TipTap's default. */
const DEFAULTS: Attrs = { start: 1, checked: false, colspan: 1, rowspan: 1, newTab: false };

const EMPTY: StoredDoc = { type: "doc", content: [{ type: "paragraph" }] };

/** `attrs` without the keys `drop` names, or nothing when none are left. */
function kept(attrs: Attrs | undefined, drop: (k: string, v: unknown) => boolean): Attrs | undefined {
  const out = Object.fromEntries(Object.entries(attrs ?? {}).filter(([k, v]) => !drop(k, v)));
  return Object.keys(out).length ? out : undefined;
}

/** The server's link: `href` or `doc`, never both, and `newTab`. */
function link(attrs: Attrs = {}): Attrs {
  const target = attrs.doc != null ? { doc: attrs.doc } : { href: attrs.href };
  return attrs.newTab != null ? { ...target, newTab: attrs.newTab } : target;
}

function strip(node: JSONContent): JSONContent {
  const { attrs, marks, content, ...out } = node;
  const allowed = ATTRS[node.type ?? ""] ?? [];
  const a = kept(attrs, (k, v) => v == null || !allowed.includes(k));
  if (a) out.attrs = a;
  // Only text carries marks on the server; TipTap can leave them on a hard break.
  if (node.type === "text" && marks?.length)
    out.marks = marks.map((m) => (m.type === "link" ? { type: "link", attrs: link(m.attrs) } : { type: m.type }));
  if (content) out.content = content.map(strip);
  return out;
}

/** A doc with no blocks gets one empty paragraph, which TipTap's `doc` needs to load. */
export function forEditor(doc: StoredDoc): StoredDoc {
  return doc.type === "doc" && !doc.content?.length ? structuredClone(EMPTY) : doc;
}

/** TipTap's `getJSON()` in the shape the server stores (D17): only the attributes it takes, links
 * as `{href}` or `{doc}` plus `newTab`, and populated documents back to ids, remembered in
 * `cache`. `field` lets the fields of block and upload nodes be walked too. */
export function normalise(json: JSONContent, field: Field = { type: "richText" }, cache: LinkCache = new Map()): StoredDoc {
  return richTextToWritable(field, strip(forEditor(json)), cache) as StoredDoc;
}

const byType = (a: JSONContent, b: JSONContent) => (a.type! < b.type! ? -1 : a.type! > b.type! ? 1 : 0);
const sameMarks = (a: JSONContent, b: JSONContent) => canonicalJson(a.marks ?? []) === canonicalJson(b.marks ?? []);

/** `doc` with the differences that don't change what it renders taken out, so the stored value
 * and the editor's output compare equal (D17): defaults and nulls dropped, marks in name order,
 * adjacent text with the same marks merged, and an empty doc given its paragraph. */
export function canonical(doc: StoredDoc): StoredDoc {
  const visit = (node: JSONContent): JSONContent => {
    const { attrs, marks, content, ...out } = node;
    const a = kept(attrs, (k, v) => v == null || DEFAULTS[k] === v);
    if (a) out.attrs = a;
    const m = marks?.map(visit).sort(byType);
    if (m?.length) out.marks = m;
    if (content) {
      out.content = [];
      for (const child of content.map(visit)) {
        const last = out.content.at(-1);
        if (last?.type === "text" && child.type === "text" && sameMarks(last, child)) last.text! += child.text!;
        else out.content.push(child);
      }
    }
    return out;
  };
  return visit(forEditor(doc));
}
