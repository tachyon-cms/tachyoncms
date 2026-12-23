import Link from "@tiptap/extension-link";
import { isAllowedUri } from "./href.ts";
import type { Accept } from "./pasted.ts";

export { isAllowedUri };

/** A `data-` attribute's JSON, or `null` when it isn't JSON. */
export function readData(el: HTMLElement, name: string): unknown {
  try {
    return JSON.parse(el.getAttribute(name) ?? "null");
  } catch {
    return null;
  }
}

/** The stored `link` mark (D17): `href` or `doc` (a link to a document), and `newTab`. Never
 * followed in the editor; typed web addresses become links only when `autolink` is on. A copy
 * of a document link carries it in `data-doc`, read back on a paste only as far as `accept`
 * lets it in; one it refuses leaves its text unlinked. */
export function linkMark(autolink: boolean, accept: Accept = () => null) {
  // Ours never has an `href` as well, so one that does is someone else's.
  const docOf = (el: HTMLElement) => (el.hasAttribute("href") ? null : accept("doc", readData(el, "data-doc")));
  return Link.extend({
    // TipTap's mark exit types a space at the end of a textblock on ArrowRight: a change nobody made.
    exitable: false,
    addAttributes() {
      return {
        href: (this.parent?.() as Record<string, unknown> | undefined)?.href,
        doc: { default: null, parseHTML: docOf, renderHTML: (a: { doc?: unknown }) => (a.doc ? { "data-doc": JSON.stringify(a.doc) } : {}) },
        // `target` isn't kept, so a copy says so itself.
        newTab: {
          default: null,
          parseHTML: (el: HTMLElement) => (el.getAttribute("target") === "_blank" || el.hasAttribute("data-new-tab") ? true : null),
          renderHTML: (a: { newTab?: unknown }) => (a.newTab ? { "data-new-tab": "" } : {}),
        },
      };
    },
    parseHTML() {
      return [...(this.parent?.() ?? []), { tag: "a[data-doc]:not([href])", getAttrs: (el: HTMLElement) => (docOf(el) ? null : false) }];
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
}
