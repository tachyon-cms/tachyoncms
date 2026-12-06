// The rich text editor (D17). Imported only by `import()`, so TipTap loads with the first rich
// text field, never with sign-in.
import "./editor.css";
import { Editor, Extension, type JSONContent, Node } from "@tiptap/core";
import { ListItem, TaskItem, TaskList } from "@tiptap/extension-list";
import Subscript from "@tiptap/extension-subscript";
import Superscript from "@tiptap/extension-superscript";
import { TableKit } from "@tiptap/extension-table";
import StarterKit from "@tiptap/starter-kit";
import { t } from "#lib/i18n/t.ts";
import { linkMark } from "./link.ts";
import { EDITOR_BLOCK, forEditor } from "./normalise.ts";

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

/** The server's atom nodes, here until their node views (19.3) as a labelled box. */
const embed = (name: string, type: string, attrs: string[], label: (a: Record<string, unknown>) => string) =>
  Node.create({
    name,
    group: "block",
    atom: true,
    selectable: true,
    addAttributes: () => Object.fromEntries(attrs.map((a) => [a, { default: null, rendered: false }])),
    renderHTML: ({ node }) => ["div", { class: "rt-embed", "data-type": type }, label(node.attrs)],
  });

const str = (v: unknown) => (typeof v === "string" ? v : "");

const embeds = [
  embed("relationship", "relationship", ["relationTo", "value"], (a) => t("richtext.embed.relationship", { collection: str(a.relationTo) })),
  embed("upload", "upload", ["relationTo", "value", "fields"], (a) => t("richtext.embed.upload", { collection: str(a.relationTo) })),
  embed(EDITOR_BLOCK, "block", ["blockType", "id", "fields"], (a) => t("richtext.embed.block", { type: str(a.blockType) })),
];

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

/** A TipTap editor in `el` holding `value` (D17). Its first `docChanged` transaction that the
 * user made, after a focus or an input event, and every one after, goes to `onUserChange`;
 * loads and what plugins append (the trailing paragraph, table fixes) never do. */
export async function createEditor(el: HTMLElement, o: EditorOptions): Promise<Editor> {
  const allowed = (f: string) => !o.features || o.features.includes(f);
  const rules = o.features ? [...o.features, ...(allowed("taskList") ? ["taskItem"] : [])] : true;
  let armed = false;
  const editor = new Editor({
    element: el,
    injectCSS: false,
    enableContentCheck: true,
    enableInputRules: rules,
    enablePasteRules: rules,
    editable: o.editable ?? true,
    editorProps: { attributes: { "aria-multiline": "true", ...o.attributes } },
    extensions: [
      StarterKit.configure({ link: false, listItem: false }).extend({
        // The server takes inline code with other marks; TipTap's own code mark excludes them all.
        // Not exitable: on ArrowRight at the end of a textblock it would type a space.
        addExtensions() {
          return (this.parent?.() ?? []).map((e) => (e.name === "code" ? e.extend({ excludes: "", exitable: false }) : e));
        },
      }),
      ListItem.extend({ content: "block+" }),
      TaskList,
      TaskItem.extend({ content: "block+" }).configure({ nested: true }),
      TableKit,
      Subscript,
      Superscript,
      linkMark(allowed("link")),
      ...embeds,
      blockShortcuts(allowed),
    ],
    content: toEditor(o.value),
    onContentError: ({ error }) => o.onContentError(error),
    // Only the transaction itself counts: one a plugin appended to a focus isn't the user's.
    onUpdate: ({ transaction }) => {
      if (armed && transaction.docChanged) o.onUserChange(editor.getJSON());
    },
  });
  const arm = () => (armed = true);
  for (const type of ["focus", "beforeinput", "input", "paste", "drop"]) editor.view.dom.addEventListener(type, arm, { capture: true });
  return editor;
}
