// The rich text editor (D17). Imported only by `import()`, so TipTap loads with the first rich
// text field, never with sign-in.
import "./editor.css";
import { Editor, Extension, getSchema, type JSONContent, Node, type NodeViewRenderer } from "@tiptap/core";
import { ListItem, TaskItem, TaskList } from "@tiptap/extension-list";
import Subscript from "@tiptap/extension-subscript";
import Superscript from "@tiptap/extension-superscript";
import { TableKit } from "@tiptap/extension-table";
import { type Node as PMNode, type Schema, Slice } from "@tiptap/pm/model";
import StarterKit from "@tiptap/starter-kit";
import { t } from "#lib/i18n/t.ts";
import { linkMark, readData } from "./link.ts";
import { EDITOR_BLOCK, forEditor } from "./normalise.ts";
import { gatePasted } from "./paste.ts";
import type { Accept, Check, Pasted } from "./pasted.ts";

export type { Editor };

export type EditorOptions = {
  /** The stored value; anything but an object loads as an empty document. */
  value: unknown;
  /** The field's `features`; without them, all are on. They gate only shortcuts and input
   * rules: the schema holds every node and mark whatever they say (R22). */
  features?: string[];
  editable?: boolean;
  /** Attributes for the editable element, such as its label. */
  attributes?: Record<string, string>;
  /** Each change the user made, as `getJSON()`. */
  onUserChange: (json: JSONContent) => void;
  /** The stored value doesn't fit the schema; the editor holds only part of it. */
  onContentError: (error: Error) => void;
  /** How the server's atom nodes show, by their stored type; a labelled box without. */
  views?: Partial<Record<"relationship" | "upload" | "block", NodeViewRenderer>>;
  /** Files pasted or dropped at `pos`; true when they're taken care of. */
  onFiles?: (files: File[], pos: number) => boolean;
  /** A pasted embed's or document link's attributes as this field may hold them, or `null` to
   * drop it (`pastedAttrs`). Without it, every one is dropped. */
  pasted?: Accept;
};

/** The stored value as the editor loads it: a document with at least one block, and `block`
 * nodes under the editor's name for them. */
function toEditor(value: unknown): JSONContent {
  const doc = typeof value === "object" && value !== null ? (value as JSONContent) : { type: "doc" };
  const rename = (n: JSONContent): JSONContent => ({
    ...n,
    ...(n.type === "block" ? { type: EDITOR_BLOCK } : {}),
    ...(Array.isArray(n.content) ? { content: n.content.map(rename) } : {}),
  });
  return rename(forEditor(doc));
}

/** Replaces what the editor shows with `value`, as a load: never a change by the user. */
export function load(editor: Editor, value: unknown) {
  editor.commands.setContent(toEditor(value), { emitUpdate: false });
}

/** One of the server's atom nodes: its node view where one is given, else a labelled box.
 * A copy carries its attributes as JSON in `data-attrs`, only what `accept` would let back in
 * (no block ids, documents by ID), and a paste reads them back only through `accept`; never as
 * attributes of their own, which TipTap would read unchecked. */
const embed = (name: string, type: Pasted, attrs: string[], label: (a: Record<string, unknown>) => string, accept: Check, view?: NodeViewRenderer) =>
  Node.create({
    name,
    group: "block",
    atom: true,
    selectable: true,
    draggable: false,
    addAttributes: () => Object.fromEntries(attrs.map((a) => [a, { default: null, rendered: false, parseHTML: () => null }])),
    parseHTML: () => [
      { tag: `div.rt-embed[data-type="${type}"]`, getAttrs: (el) => accept(type, readData(el, "data-attrs")) ?? false },
      // One this field can't hold goes whole: its label isn't text anyone wrote.
      { tag: `div.rt-embed[data-type="${type}"]`, ignore: true },
    ],
    renderHTML: ({ node }) => ["div", { class: "rt-embed", "data-type": type, "data-attrs": JSON.stringify(accept(type, node.attrs) ?? {}) }, label(node.attrs)],
    ...(view && { addNodeView: () => view }),
  });

const str = (v: unknown) => (typeof v === "string" ? v : "");

const embeds = (accept: Check, views: EditorOptions["views"] = {}) => [
  embed("relationship", "relationship", ["relationTo", "value"], (a) => t("richtext.embed.relationship", { collection: str(a.relationTo) }), accept, views.relationship),
  embed("upload", "upload", ["relationTo", "value", "fields"], (a) => t("richtext.embed.upload", { collection: str(a.relationTo) }), accept, views.upload),
  embed(EDITOR_BLOCK, "block", ["blockType", "id", "fields"], (a) => t("richtext.embed.block", { type: str(a.blockType) }), accept, views.block),
];

/** The key that makes a drag a copy, as ProseMirror reads it (`dragCopyModifier`): Alt on a Mac,
 * an iPhone or an iPad, Ctrl elsewhere. */
const nav = typeof navigator !== "undefined" ? navigator : undefined;
const ios = !!nav && /Apple Computer/.test(nav.vendor) && (/Mobile\/\w+/.test(nav.userAgent) || nav.maxTouchPoints > 2);
const COPY_KEY = ios || (!!nav && /Mac/.test(nav.platform)) ? "altKey" : "ctrlKey";

/** The most grid cells a table in pasted rich text may cover: the server's node limit. A wider
 * one would have the editor pad every row out to it. */
const MAX_GRID = 50_000;

/** Whether `table` is one the server takes (`table` in `richtext/mod.rs`): every row holds a
 * cell and spans as many columns, counting cells reaching down from above, none past the last. */
function square(table: PMNode): boolean {
  const rows = table.childCount;
  const carried = new Array<number>(rows).fill(0);
  let first = -1;
  for (let r = 0; r < rows; r++) {
    const row = table.child(r);
    let width = carried[r];
    if (!row.childCount) return false;
    for (const cell of row.children) {
      const { colspan, rowspan } = cell.attrs as { colspan: number; rowspan: number };
      if (rowspan > rows - r) return false;
      width += colspan;
      for (let k = r + 1; k < r + rowspan; k++) carried[k] += colspan;
    }
    if (first < 0) first = width;
    else if (width !== first) return false;
  }
  return first * rows <= MAX_GRID;
}

/** Rich text from inside a pasted embed's fields, as `schema` holds it: its content model
 * checked, attributes the server refuses put back to their defaults as a paste's are
 * (`gatePasted`), and tables the server takes. `null` when it doesn't fit. */
export function nestedDoc(schema: Schema, doc: unknown): JSONContent | null {
  try {
    const node = schema.nodeFromJSON(toEditor(doc));
    const out = schema.topNodeType.create(null, gatePasted(new Slice(node.content, 0, 0), () => true).content);
    out.check();
    let ok = true;
    out.descendants((n) => (ok &&= n.type.name !== "table" || square(n)));
    return ok ? out.toJSON() : null;
  } catch {
    return null;
  }
}


/** Editors whose transactions are the user's from now on (see `createEditor`). */
const armed = new WeakSet<Editor>();

/** Counts what `editor` does next as the user's: for a toolbar, which acts before the editor
 * has focus. Opening a menu changes no document, so arming for one writes nothing. */
export const arm = (editor: Editor) => void armed.add(editor);

/** The files a paste or drop carries, if any. */
const filesOf = (data: DataTransfer | null | undefined) => [...(data?.files ?? [])];

/** Each feature's keyboard shortcuts, as the extensions bind them. */
const SHORTCUTS: Record<string, string[]> = {
  bold: ["Mod-b", "Mod-B"],
  italic: ["Mod-i", "Mod-I"],
  underline: ["Mod-u", "Mod-U"],
  strike: ["Mod-Shift-s"],
  code: ["Mod-e"],
  subscript: ["Mod-,"],
  superscript: ["Mod-."],
  heading: [1, 2, 3, 4, 5, 6].map((l) => `Mod-Alt-${l}`),
  bulletList: ["Mod-Shift-8"],
  orderedList: ["Mod-Shift-7"],
  taskList: ["Mod-Shift-9"],
  blockquote: ["Mod-Shift-b"],
  codeBlock: ["Mod-Alt-c"],
  hardBreak: ["Mod-Enter", "Shift-Enter"],
};

/** Swallows the shortcuts of features the field doesn't allow, ahead of every extension. */
const blockShortcuts = (allowed: (f: string) => boolean) =>
  Extension.create({
    name: "featureShortcuts",
    priority: 10_000,
    addKeyboardShortcuts: () =>
      Object.fromEntries(
        Object.entries(SHORTCUTS)
          .filter(([f]) => !allowed(f))
          .flatMap(([, keys]) => keys.map((k) => [k, () => true])),
      ),
  });

/** `html` without `<style>`, `<script>` or `<link>` tags. Repeated until nothing changes, so a
 * tag split around another (`<scr<script></script>ipt>`) can't come back together. */
export function stripStyles(html: string): string {
  // A whole pair where one closes, else the lone opening tag, so no text outside them is lost.
  const tags = /<(style|script)\b[^>]*>[\s\S]*?<\/\1\s*>|<(?:style|script|link)\b[^>]*>/gi;
  let before: string;
  do {
    before = html;
    html = html.replace(tags, "");
  } while (html !== before);
  return html;
}

/** A TipTap editor in `el` holding `value` (D17). Its first `docChanged` transaction that the
 * user made, after a focus or an input event, and every one after, goes to `onUserChange`;
 * loads and what plugins append (the trailing paragraph, table fixes) never do. */
export async function createEditor(el: HTMLElement, o: EditorOptions): Promise<Editor> {
  const allowed = (f: string) => !o.features || o.features.includes(f);
  const accept: Accept = o.pasted ?? (() => null);
  // Called only once `schema` below is made: on a paste, a copy or the first render.
  const check: Check = (type, attrs) => accept(type, attrs, (doc) => nestedDoc(schema, doc));
  let dropped: DragEvent | undefined;
  const rules = o.features ? [...o.features, ...(allowed("taskList") ? ["taskItem"] : [])] : true;
  const extensions = [
    StarterKit.configure({ link: false, listItem: false }).extend({
      // The server takes inline code with other marks; TipTap's own code mark excludes them all.
      // Not exitable: on ArrowRight at the end of a textblock it would type a space.
      addExtensions() {
        return (this.parent?.() ?? []).map((e) =>
          e.name === "code"
            ? e.extend({ excludes: "", exitable: false })
            : // Its level is the tag's: a `level` attribute on pasted markup would be read first.
              e.name === "heading"
              ? e.extend({ addAttributes: () => ({ level: { default: 1, rendered: false, parseHTML: (el: HTMLElement) => Number(el.tagName.slice(1)) } }) })
              : e,
        );
      },
    }),
    ListItem.extend({ content: "block+" }),
    TaskList,
    TaskItem.extend({ content: "block+" }).configure({ nested: true }),
    TableKit,
    Subscript,
    Superscript,
    linkMark(allowed("link"), check),
    ...embeds(check, o.views),
    blockShortcuts(allowed),
  ];
  const schema = getSchema(extensions);
  const editor = new Editor({
    element: el,
    injectCSS: false,
    enableContentCheck: true,
    enableInputRules: rules,
    enablePasteRules: rules,
    editable: o.editable ?? true,
    editorProps: {
      attributes: { "aria-multiline": "true", ...o.attributes },
      // ProseMirror parses pasted HTML in a document the admin's CSP still covers, where a
      // `<style>` is a violation even though nothing would apply it; none has a node to become.
      // Whole pairs first, then a lone opening tag, so no text outside them is ever lost.
      transformPastedHTML: stripStyles,
      // A drag inside this editor brings its own slice: a move keeps its nodes as they are; a
      // copy, as ProseMirror reads the drop, and anything pasted go through `check`.
      transformPasted: (slice, view) => gatePasted(slice, allowed, view.dragging?.slice === slice && !!dropped && !dropped[COPY_KEY] ? undefined : check),
      handlePaste: (view, event) => {
        const files = filesOf(event.clipboardData);
        return files.length > 0 && !!o.onFiles?.(files, view.state.selection.from);
      },
      handleDrop: (view, event, _slice, moved) => {
        const files = moved ? [] : filesOf(event.dataTransfer);
        const pos = view.posAtCoords({ left: event.clientX, top: event.clientY })?.pos ?? view.state.selection.from;
        return files.length > 0 && !!o.onFiles?.(files, pos);
      },
    },
    extensions,
    content: toEditor(o.value),
    onContentError: ({ error }) => o.onContentError(error),
    // Only the transaction itself counts: one a plugin appended to a focus isn't the user's.
    onUpdate: ({ transaction }) => {
      if (armed.has(editor) && transaction.docChanged) o.onUserChange(editor.getJSON());
    },
  });
  for (const type of ["focus", "beforeinput", "input", "paste", "drop"]) editor.view.dom.addEventListener(type, () => arm(editor), { capture: true });
  editor.view.dom.addEventListener("drop", (e) => (dropped = e), { capture: true });
  return editor;
}
