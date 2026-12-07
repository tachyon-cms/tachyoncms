import type { Editor, NodeViewRenderer, NodeViewRendererProps } from "@tiptap/core";
import { type Component, mount, unmount } from "svelte";
import type { Field } from "#lib/session.svelte.ts";

type Attrs = Record<string, unknown>;

/** What a node view gets: the node's attributes as they are now, where the node sits in the
 * stored value (`content.2.content.0`), and what it may do to the document. */
export type NodeViewProps = {
  field: Field;
  /** The rich text field's own data path. */
  base: string;
  attrs: Attrs;
  at: string;
  readOnly: boolean;
  /** Replaces the node's attributes: an edit, so only on the user's say. */
  set: (attrs: Attrs) => void;
  remove: () => void;
  /** Moves the node past its neighbour before (-1) or after (1); `canMove` says if there is one. */
  move: (by: -1 | 1) => void;
  canMove: (by: -1 | 1) => boolean;
};

type Base = {
  field: Field;
  base: string;
  readOnly: boolean;
  context: Map<unknown, unknown>;
  /** Counts what the editor does next as the user's (`arm` in editor.ts). */
  arm: (editor: Editor) => void;
};

/** Where the node at `pos` sits in the stored value. Block indices are the stored ones: the
 * editor rewrites only inline content and appends after the last block. */
function pathAt(editor: Editor, pos: number): string {
  const at = editor.state.doc.resolve(pos);
  return Array.from({ length: at.depth + 1 }, (_, d) => `content.${at.index(d)}`).join(".");
}

/** A TipTap node view that mounts `view`, a Svelte component, with the form's context. What
 * it shows beyond the node's attributes (titles, thumbnails) it reads for itself: nothing it
 * draws ever writes to the document. */
export function svelteView(view: Component<NodeViewProps>, base: () => Base): NodeViewRenderer {
  return ({ editor, node, getPos }: NodeViewRendererProps) => {
    const dom = document.createElement("div");
    dom.className = "rt-node";
    dom.contentEditable = "false";
    const pos = () => (typeof getPos === "function" ? getPos() : undefined);
    const current = () => {
      const p = pos();
      return p == null ? undefined : { p, n: editor.state.doc.nodeAt(p) };
    };
    const sibling = (by: -1 | 1) => {
      const c = current();
      if (!c?.n) return undefined;
      const rp = editor.state.doc.resolve(c.p);
      const i = rp.index() + by;
      return i < 0 || i >= rp.parent.childCount ? undefined : { ...c, n: c.n, other: rp.parent.child(i) };
    };
    const b = base();
    let seen = $state(0);
    const props: NodeViewProps = $state({
      field: b.field,
      base: b.base,
      readOnly: b.readOnly,
      attrs: { ...node.attrs },
      at: pos() == null ? "" : pathAt(editor, pos()!),
      // Each of these answers a press in the view, which Safari doesn't focus: the user's edit.
      set: (attrs) => {
        b.arm(editor);
        const p = pos();
        if (p != null) editor.view.dispatch(editor.state.tr.setNodeMarkup(p, undefined, attrs));
      },
      remove: () => {
        b.arm(editor);
        const c = current();
        if (c?.n) editor.chain().focus().deleteRange({ from: c.p, to: c.p + c.n.nodeSize }).run();
      },
      move: (by) => {
        const s = sibling(by);
        if (!s) return;
        b.arm(editor);
        const to = by < 0 ? s.p - s.other.nodeSize : s.p + s.other.nodeSize;
        editor.view.dispatch(editor.state.tr.delete(s.p, s.p + s.n.nodeSize).insert(to, s.n));
        // The moved node is drawn anew: the same control has focus there, or its other one at an end.
        const drawn = editor.view.nodeDOM(to) as HTMLElement | null;
        const pick = (act: string) => drawn?.querySelector<HTMLElement>(`[data-act="${act}"]:not(:disabled)`);
        (pick(by < 0 ? "up" : "down") ?? pick(by < 0 ? "down" : "up"))?.focus();
      },
      canMove: (by) => {
        void seen;
        return !!sibling(by);
      },
    });
    const shown = mount(view, { target: dom, props, context: b.context });
    // Each transaction may move the node, and its neighbours with it.
    const moved = () => {
      const p = pos();
      if (p != null) props.at = pathAt(editor, p);
      seen++;
    };
    editor.on("transaction", moved);
    return {
      dom,
      update: (next) => {
        if (next.type !== node.type) return false;
        props.attrs = { ...next.attrs };
        return true;
      },
      // The view's own controls take their own events; ProseMirror keeps the frame's.
      stopEvent: (e) => e.target !== dom && dom.contains(e.target as globalThis.Node),
      ignoreMutation: () => true,
      destroy: () => {
        editor.off("transaction", moved);
        void unmount(shown);
      },
    };
  };
}
