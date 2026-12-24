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

/** The most grid cells a pasted table may cover: the server's node limit. A wider one would have
 * the editor pad every row out to it. */
export const MAX_GRID = 50_000;

/** What `table` looks like to the server (`table` in `richtext/mod.rs`): whether it's `square`,
 * every row holding a cell and spanning as many columns, counting cells reaching down from
 * above, none past the last row; and the `grid` the editor would pad it out to, its widest row
 * by its rows. */
function shape(table: Node): { square: boolean; grid: number } {
  const rows = table.childCount;
  const carried = new Array<number>(rows).fill(0);
  let [square, first, widest] = [true, -1, 0];
  for (let r = 0; r < rows; r++) {
    const row = table.child(r);
    let width = carried[r];
    if (!row.childCount) square = false;
    for (const cell of row.children) {
      const { colspan, rowspan } = cell.attrs as { colspan: number; rowspan: number };
      if (rowspan > rows - r) square = false;
      width += colspan;
      for (let k = r + 1; k < Math.min(rows, r + rowspan); k++) carried[k] += colspan;
    }
    if (first < 0) first = width;
    else if (width !== first) square = false;
    widest = Math.max(widest, width);
  }
  return { square, grid: widest * rows };
}

/** Whether a pasted `table` may stay one: never past `MAX_GRID` cells; `strict`, also one the
 * server takes as it is. Otherwise the editor squares it, as it does any table it holds. */
function fits(table: Node, strict: boolean): boolean {
  const { square, grid } = shape(table);
  return grid <= MAX_GRID && (square || !strict);
}

/** Thrown by a strict gate at a table that doesn't `fit`. */
class NotSquare extends Error {}

/** How `gate` goes: what each embed is held to, whether a table that isn't square throws
 * (`strict`) or is unwrapped, and a node on the slice's open edge, a part of a table copied
 * cell by cell, which isn't a whole table to judge. */
type How = { embed?: Check; strict: boolean; open: Set<Node> };

const EMBEDS: Record<string, Pasted> = { relationship: "relationship", upload: "upload", [EDITOR_BLOCK]: "block" };

function gate(nodes: readonly Node[], allowed: (f: string) => boolean, how: How): Node[] {
  const { embed } = how;
  // A list, quote or table taken apart: its blocks, without it.
  const unwrap = (list: Node[]): Node[] => list.flatMap((k) => (PARTS.has(k.type.name) ? unwrap([...k.children]) : [k]));
  return nodes.flatMap((n): Node[] => {
    const schema = n.type.schema;
    if (n.isText) return [n.mark(n.marks.filter((m) => !FEATURES.includes(m.type.name) || allowed(m.type.name)))];
    const name = n.type.name === EDITOR_BLOCK ? "block" : n.type.name;
    const kids = gate(n.children, allowed, how);
    if (!FEATURES.includes(name) || allowed(name)) {
      const type = EMBEDS[n.type.name];
      if (embed && type) {
        const a = embed(type, n.attrs);
        return a ? [n.type.create(a)] : [];
      }
      const attrs = fixAttrs(n);
      const out = attrs ? n.type.create(attrs, kids, n.marks) : n.copy(Fragment.from(kids));
      if (name !== "table" || how.open.has(n) || fits(out, how.strict)) return [out];
      if (how.strict) throw new NotSquare();
      return unwrap(kids);
    }
    if (name === "hardBreak") return [schema.text(" ")];
    if (n.isTextblock) return [schema.nodes.paragraph.create(null, kids)];
    if (n.isLeaf) return [];
    // A list, quote or table the field doesn't allow.
    return unwrap(kids);
  });
}

/** `slice` with only what `allowed` lets in and what the server takes. With `embed`, each embed
 * is held to it too: a drag that copies within the editor brings its own nodes, block ids and
 * all, never through the clipboard's checks. A whole table too big to lay out is unwrapped to
 * its cells' blocks; `strict`, one the server wouldn't take as it is throws too. */
export function gatePasted(slice: Slice, allowed: (f: string) => boolean, embed?: Check, strict = false): Slice {
  const c = slice.content;
  const open = new Set([...(slice.openStart && c.firstChild ? [c.firstChild] : []), ...(slice.openEnd && c.lastChild ? [c.lastChild] : [])]);
  const nodes = gate(c.content, allowed, { embed, strict, open });
  const same = nodes.length === slice.content.childCount && nodes.every((n, i) => n.type === slice.content.child(i).type);
  const content = Fragment.from(nodes);
  // Unwrapped, the slice's open depths no longer fit; open it as far as it now goes.
  return same ? new Slice(content, slice.openStart, slice.openEnd) : Slice.maxOpen(content);
}
