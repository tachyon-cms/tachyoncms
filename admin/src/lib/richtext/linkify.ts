// Stands in for `linkifyjs`, which `@tiptap/extension-link` imports to find web addresses in
// typed and pasted text (vite.config.ts aliases it here). Our `shouldAutoLink` only takes an
// address starting `http://` or `https://`, so that is all this finds: linkify's grammar for
// bare domains, emails and every TLD was ~6 KB gzip of addresses we'd refuse anyway.

type Token = { type: string; value: string; isLink: boolean; href: string; start: number; end: number; toObject: () => Token };

// Not after a letter or digit, so `xhttps://a.b` stays text; a host must follow the slashes.
const ADDRESS = /(?<![\p{L}\p{N}_])https?:\/\/[\p{L}\p{N}][^\s<>"]*/giu;
const PAIRS: Record<string, string> = { ")": "(", "]": "[", "}": "{" };

/** Drops what ends a sentence rather than the address: `.`, `,`, quotes, and a closing
 * bracket the address never opened, as in `(see https://a.example)`. */
function trim(url: string): string {
  for (;;) {
    const last = url.at(-1) ?? "";
    const open = PAIRS[last];
    if (/[.,:;!?'*]/.test(last)) url = url.slice(0, -1);
    else if (open && url.split(open).length < url.split(last).length) url = url.slice(0, -1);
    else return url;
  }
}

function token(type: string, value: string, start: number): Token {
  const t = { type, value, isLink: type === "url", href: value, start, end: start + value.length } as Token;
  t.toObject = () => t;
  return t;
}

export function find(text: string): Token[] {
  return [...text.matchAll(ADDRESS)].map((m) => token("url", trim(m[0]), m.index));
}

/** The text split into links and the text between them. */
export function tokenize(text: string): Token[] {
  const out: Token[] = [];
  let at = 0;
  for (const link of find(text)) {
    if (link.start > at) out.push(token("text", text.slice(at, link.start), at));
    out.push(link);
    at = link.end;
  }
  if (at < text.length) out.push(token("text", text.slice(at), at));
  return out;
}

// The extension registers its `protocols` option here; ours is empty.
export function registerCustomProtocol(): void {}
export function reset(): void {}
