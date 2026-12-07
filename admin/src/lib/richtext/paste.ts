// What a paste or drop may bring in (D17): ProseMirror has already parsed it into the schema,
// so scripts, styles and attributes without a parse rule are gone. Left to do here: what the
// field's `features` don't allow, and values the server would refuse.
import { Fragment, type Node, Slice } from "@tiptap/pm/model";
import { EDITOR_BLOCK, FEATURES } from "./normalise.ts";

/** The server's limit on a cell's span (`richtext/mod.rs` `MAX_SPAN`). */
const MAX_SPAN = 1000;
/** A code block language the server takes. */
const LANGUAGE = /^[A-Za-z0-9_+-]{0,32}$/;
/** Nodes that only exist inside a list or table: unwrapped with it. */
const PARTS = new Set(["listItem", "taskItem", "tableRow", "tableCell", "tableHeader"]);

const span = (v: unknown) => typeof v === "number" && Number.isInteger(v) && v >= 1 && v <= MAX_SPAN;

/** `node`'s attributes with what the server refuses put back to its default. */
function fixAttrs(node: Node): Record<string, unknown> | null {
  const a = node.attrs;
  if (node.type.name === "codeBlock" && a.language != null && !(typeof a.language === "string" && LANGUAGE.test(a.language))) return { ...a, language: null };
  // A span too wide would have the table fix pad every other row out to it.
  if ((node.type.name === "tableCell" || node.type.name === "tableHeader") && (!span(a.colspan) || !span(a.rowspan)))
    return { ...a, colspan: span(a.colspan) ? a.colspan : 1, rowspan: span(a.rowspan) ? a.rowspan : 1, colwidth: null };
  return null;
}

function gate(nodes: readonly Node[], allowed: (f: string) => boolean): Node[] {
  return nodes.flatMap((n): Node[] => {
    const schema = n.type.schema;
    if (n.isText) return [n.mark(n.marks.filter((m) => !FEATURES.includes(m.type.name) || allowed(m.type.name)))];
    const name = n.type.name === EDITOR_BLOCK ? "block" : n.type.name;
    const kids = gate(n.children, allowed);
    if (!FEATURES.includes(name) || allowed(name)) {
      const attrs = fixAttrs(n);
      return [attrs ? n.type.create(attrs, kids, n.marks) : n.copy(Fragment.from(kids))];
    }
    if (name === "hardBreak") return [schema.text(" ")];
    if (n.isTextblock) return [schema.nodes.paragraph.create(null, kids)];
    if (n.isLeaf) return [];
    // A list, quote or table the field doesn't allow: its blocks, without it.
    const unwrap = (list: Node[]): Node[] => list.flatMap((k) => (PARTS.has(k.type.name) ? unwrap([...k.children]) : [k]));
    return unwrap(kids);
  });
}

/** `slice` with only what `allowed` lets in and what the server takes. */
export function gatePasted(slice: Slice, allowed: (f: string) => boolean): Slice {
  const nodes = gate(slice.content.content, allowed);
  const same = nodes.length === slice.content.childCount && nodes.every((n, i) => n.type === slice.content.child(i).type);
  const content = Fragment.from(nodes);
  // Unwrapped, the slice's open depths no longer fit; open it as far as it now goes.
  return same ? new Slice(content, slice.openStart, slice.openEnd) : Slice.maxOpen(content);
}
