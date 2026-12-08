import type { JSONContent } from "@tiptap/core";
import { canonicalJson } from "#lib/form/canonical.ts";
import { type LinkCache, richTextToWritable } from "#lib/form/values.ts";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import { isAllowedUri } from "./href.ts";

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
  const target = attrs.doc != null ? { doc: attrs.doc } : attrs.href != null ? { href: attrs.href } : {};
  return attrs.newTab != null ? { ...target, newTab: attrs.newTab } : target;
}

/** Every node type the server takes (`node_spec`), and whether it holds `content`. */
const NODES: Record<string, boolean> = {
  doc: true,
  paragraph: true,
  text: false,
  heading: true,
  bulletList: true,
  orderedList: true,
  listItem: true,
  taskList: true,
  taskItem: true,
  blockquote: true,
  horizontalRule: false,
  hardBreak: false,
  codeBlock: true,
  table: true,
  tableRow: true,
  tableCell: true,
  tableHeader: true,
  relationship: false,
  block: false,
  upload: false,
};

/** Every mark the server takes. */
const MARKS = ["bold", "italic", "underline", "strike", "link", "code", "subscript", "superscript"];

/** The order the server's reader nests marks in (`normal.rs` `ORDER`, R37), so text saved here
 * and text saved from Markdown come out the same. Its stable sort by position puts the marks it
 * doesn't list first, as `indexOf`'s -1 does here. */
const ORDER = ["bold", "italic", "underline", "strike", "link", "code"];

/** Whether `key` may sit on a node of type `type`. `marks` may: TipTap leaves them on a hard
 * break, and `strip` drops them there. */
const ownKey = (type: string, key: string) =>
  key === "type" || key === "attrs" || key === "marks" || (key === "content" ? NODES[type] : key === "text" && type === "text");

// The editor's schema can't make any of these, so one here is a bug: fail before it's sent.
function check(node: JSONContent) {
  const type = node.type ?? "";
  if (!Object.hasOwn(NODES, type)) throw new Error(`rich text: unknown node type "${type}"`);
  const extra = Object.keys(node).find((k) => !ownKey(type, k));
  if (extra) throw new Error(`rich text: unknown key "${extra}" on "${type}"`);
  const mark = node.marks?.find((m) => !MARKS.includes(m.type));
  if (mark) throw new Error(`rich text: unknown mark type "${mark.type}"`);
}

/** The name the editor gives the server's `block` node: in ProseMirror a node named `block`
 * would hide the `block` group every container's content is written in. */
export const EDITOR_BLOCK = "embeddedBlock";

/** A code block language the server takes (`richtext/mod.rs`); pasted HTML can bring others. */
const LANGUAGE = /^[A-Za-z0-9_+-]{0,32}$/;

function strip(input: JSONContent): JSONContent {
  const node = input.type === EDITOR_BLOCK ? { ...input, type: "block" } : input;
  check(node);
  const { attrs, marks, content, ...out } = node;
  const allowed = ATTRS[node.type ?? ""] ?? [];
  const a = kept(attrs, (k, v) => v == null || !allowed.includes(k) || (k === "language" && !(typeof v === "string" && LANGUAGE.test(v))));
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
 * `cache`. `field` lets the fields of block and upload nodes be walked too, a shared block's
 * from `schemas`. */
export function normalise(json: JSONContent, field: Field = { type: "richText" }, cache: LinkCache = new Map(), schemas: SchemaEntry[] = []): StoredDoc {
  return richTextToWritable(field, strip(forEditor(untrailed(json))), cache, schemas) as StoredDoc;
}

/** `doc` without the empty paragraph the editor keeps after a last block that isn't one (a
 * list, table, rule or embed), so the caret has somewhere to go: it's the editor's, not the
 * text's, and storing it would draw an empty paragraph and keep an undone edit dirty. */
export function untrailed(doc: JSONContent): JSONContent {
  const c = doc.content ?? [];
  const last = c.at(-1);
  const empty = last?.type === "paragraph" && !last.content?.length;
  return doc.type === "doc" && empty && c.length > 1 && c.at(-2)?.type !== "paragraph" ? { ...doc, content: c.slice(0, -1) } : doc;
}

const byType = (a: JSONContent, b: JSONContent) => ORDER.indexOf(a.type!) - ORDER.indexOf(b.type!);
const sameMarks = (a: JSONContent, b: JSONContent) => canonicalJson(a.marks ?? []) === canonicalJson(b.marks ?? []);

/** `doc` with the differences that don't change what it renders taken out, so the stored value
 * and the editor's output compare equal (D17): defaults and nulls dropped, marks in the server's
 * reader order, adjacent text with the same marks merged, and an empty doc given its paragraph. */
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

const INLINE = new Set(["paragraph", "heading", "codeBlock"]);

/** What `doc` says, as plain text: a line per block, a hard break as a new line. */
export function plainText(doc: unknown): string {
  if (typeof doc !== "object" || doc === null) return "";
  const node = doc as JSONContent;
  if (node.type === "text") return node.text ?? "";
  if (node.type === "hardBreak") return "\n";
  const parts = (Array.isArray(node.content) ? node.content : []).map(plainText);
  return INLINE.has(node.type ?? "") ? parts.join("") : parts.filter(Boolean).join("\n");
}

/** Every node and mark type a field's `features` can turn off; each is its feature's name. */
export const FEATURES = [
  "bold",
  "italic",
  "underline",
  "strike",
  "subscript",
  "superscript",
  "code",
  "link",
  "heading",
  "bulletList",
  "orderedList",
  "taskList",
  "blockquote",
  "horizontalRule",
  "hardBreak",
  "table",
  "codeBlock",
  "relationship",
  "block",
  "upload",
];

/** The features `doc` uses that `features` leaves out, each once, in the order met. A field
 * without `features` allows them all. */
export function disallowed(doc: unknown, features: string[] | undefined): string[] {
  const out = new Set<string>();
  if (!features) return [];
  const visit = (n: JSONContent) => {
    for (const t of [n.type, ...(n.marks ?? []).map((m) => m.type)])
      if (t && FEATURES.includes(t) && !features.includes(t)) out.add(t);
    (n.content ?? []).forEach(visit);
  };
  if (typeof doc === "object" && doc !== null) visit(doc as JSONContent);
  return [...out];
}

/** The `href`s in `doc` the server refuses, each once: what the editor shows as an empty link
 * and a save would be refused for. */
export function refusedHrefs(doc: unknown): string[] {
  const out = new Set<string>();
  const visit = (n: JSONContent) => {
    for (const m of n.marks ?? []) if (m.type === "link" && m.attrs?.href != null && !isAllowedUri(m.attrs.href)) out.add(String(m.attrs.href));
    (n.content ?? []).forEach(visit);
  };
  if (typeof doc === "object" && doc !== null) visit(doc as JSONContent);
  return [...out];
}
