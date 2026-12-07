import Link from "@tiptap/extension-link";
import { isAllowedUri } from "./href.ts";

export { isAllowedUri };

/** The stored `link` mark (D17): `href` or `doc` (a link to a document), and `newTab`. Never
 * followed in the editor; typed web addresses become links only when `autolink` is on. */
export const linkMark = (autolink: boolean) =>
  Link.extend({
    // TipTap's mark exit types a space at the end of a textblock on ArrowRight: a change nobody made.
    exitable: false,
    addAttributes() {
      return {
        href: (this.parent?.() as Record<string, unknown> | undefined)?.href,
        // Pasted markup names neither: a document link is chosen in the dialog, never parsed
        // from HTML, and a new tab is only what `target="_blank"` asks for.
        doc: { default: null, rendered: false, parseHTML: () => null },
        newTab: { default: null, rendered: false, parseHTML: (el: HTMLElement) => (el.getAttribute("target") === "_blank" ? true : null) },
      };
    },
    // Read-only, the editor's links are focusable and clickable, so they get nothing to follow;
    // nor does a link to a document, which has no web address of its own (`href=""` is this page).
    renderHTML(props) {
      const out = this.parent!(props);
      if (!Array.isArray(out)) return out;
      const [tag, attrs, ...rest] = out as [string, Record<string, unknown>, ...unknown[]];
      if (this.editor?.options.editable && attrs.href) return out;
      const kept = { ...attrs };
      delete kept.href;
      return [tag, kept, ...rest] as typeof out;
    },
  }).configure({
    openOnClick: false,
    autolink,
    linkOnPaste: autolink,
    // `target` isn't an attribute the server keeps; the editor never opens links anyway.
    HTMLAttributes: { target: null, rel: "noopener noreferrer nofollow" },
    isAllowedUri,
    // Only a typed web address: never a bare domain or an email turned into a link by itself.
    shouldAutoLink: (url) => /^https?:\/\//i.test(url) && isAllowedUri(url),
  });
