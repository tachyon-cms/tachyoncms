import Link from "@tiptap/extension-link";
import { isAllowedUri } from "./href.ts";
import type { Accept } from "./pasted.ts";

export { isAllowedUri };

/** The most a pasted `data-` attribute may hold: far past any real embed, and short of what
 * would make reading the editor's JSON back overflow the stack. */
const MAX_DATA = 1 << 20;
const MAX_DEPTH = 128;

/** Whether `v` nests deeper than `max`, counted without recursing. */
function tooDeep(v: unknown, max: number): boolean {
  const stack: [unknown, number][] = [[v, 1]];
  for (let top = stack.pop(); top; top = stack.pop()) {
    const [x, d] = top;
    if (typeof x !== "object" || x === null) continue;
    if (d > max) return true;
    for (const y of Object.values(x)) stack.push([y, d + 1]);
  }
  return false;
}

/** A `data-` attribute's JSON, or `null` when it isn't JSON or holds too much. */
export function readData(el: HTMLElement, name: string): unknown {
  const raw = el.getAttribute(name) ?? "null";
  if (raw.length > MAX_DATA) return null;
  try {
    const v: unknown = JSON.parse(raw);
    return tooDeep(v, MAX_DEPTH) ? null : v;
  } catch {
    return null;
  }
}

/** A link's document as its ID, when it's populated. */
export const docId = (v: unknown) => (typeof v === "object" && v !== null && "id" in v ? v.id : v);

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
        doc: {
          default: null,
          parseHTML: docOf,
          renderHTML: ({ doc }: { doc?: { relationTo?: unknown; value?: unknown } }) =>
            doc ? { "data-doc": JSON.stringify({ relationTo: doc.relationTo, value: docId(doc.value) }) } : {},
        },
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
