// What a paste or drop may bring in (D17): ProseMirror has already parsed it into the schema,
// so scripts, styles and attributes without a parse rule are gone. Left to do here: what the
// field's `features` don't allow, and values the server would refuse.
import { Fragment, type Node, Slice } from "@tiptap/pm/model";
import { EDITOR_BLOCK, FEATURES } from "./normalise.ts";
import type { Check, Pasted } from "./pasted.ts";


/** The server's limits (`richtext/mod.rs`): a cell's span, and an ordered list's start. */
const MAX_SPAN = 1000;
const MAX_START = 1_000_000;
/** A code block language the server takes. */
const LANGUAGE = /^[A-Za-z0-9_+-]{0,32}$/;
/** Nodes that only exist inside a list or table: unwrapped with it. */
const PARTS = new Set(["listItem", "taskItem", "tableRow", "tableCell", "tableHeader"]);

const span = (v: unknown) => typeof v === "number" && Number.isInteger(v) && v >= 1 && v <= MAX_SPAN;

const whole = (v: unknown, min: number, max: number) => typeof v === "number" && Number.isInteger(v) && v >= min && v <= max;

/** `node`'s attributes with what the server refuses put back to its default. */
function fixAttrs(node: Node): Record<string, unknown> | null {
  const a = node.attrs;
  switch (node.type.name) {
    case "codeBlock":
      return a.language != null && !(typeof a.language === "string" && LANGUAGE.test(a.language)) ? { ...a, language: null } : null;
    case "heading":
      return whole(a.level, 1, 6) ? null : { ...a, level: 1 };
    case "taskItem":
      return typeof a.checked === "boolean" ? null : { ...a, checked: false };
    case "orderedList":
      return whole(a.start, 0, MAX_START) ? null : { ...a, start: 1 };
    case "tableCell":
    case "tableHeader": {
      // A span too wide would have the table fix pad every other row out to it.
      const colspan = span(a.colspan) ? (a.colspan as number) : 1;
      const rowspan = span(a.rowspan) ? a.rowspan : 1;
      const w = a.colwidth as unknown;
      const colwidth = Array.isArray(w) && w.length === colspan && w.every((n) => whole(n, 1, Number.MAX_SAFE_INTEGER)) ? w : null;
      return colspan === a.colspan && rowspan === a.rowspan && colwidth === w ? null : { ...a, colspan, rowspan, colwidth };
    }
  }
  return null;
}

const EMBEDS: Record<string, Pasted> = { relationship: "relationship", upload: "upload", [EDITOR_BLOCK]: "block" };

function gate(nodes: readonly Node[], allowed: (f: string) => boolean, embed?: Check): Node[] {
  return nodes.flatMap((n): Node[] => {
    const schema = n.type.schema;
    if (n.isText) return [n.mark(n.marks.filter((m) => !FEATURES.includes(m.type.name) || allowed(m.type.name)))];
    const name = n.type.name === EDITOR_BLOCK ? "block" : n.type.name;
    const kids = gate(n.children, allowed, embed);
    if (!FEATURES.includes(name) || allowed(name)) {
      const type = EMBEDS[n.type.name];
      if (embed && type) {
        const a = embed(type, n.attrs);
        return a ? [n.type.create(a)] : [];
      }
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

/** `slice` with only what `allowed` lets in and what the server takes. With `embed`, each embed
 * is held to it too: a drag that copies within the editor brings its own nodes, block ids and
 * all, never through the clipboard's checks. */
export function gatePasted(slice: Slice, allowed: (f: string) => boolean, embed?: Check): Slice {
  const nodes = gate(slice.content.content, allowed, embed);
  const same = nodes.length === slice.content.childCount && nodes.every((n, i) => n.type === slice.content.child(i).type);
  const content = Fragment.from(nodes);
  // Unwrapped, the slice's open depths no longer fit; open it as far as it now goes.
  return same ? new Slice(content, slice.openStart, slice.openEnd) : Slice.maxOpen(content);
}
