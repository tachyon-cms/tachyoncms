// Stands in for `linkifyjs`, which `@tiptap/extension-link` imports to find web addresses in
// typed and pasted text (vite.config.ts aliases it here). Our `shouldAutoLink` only takes an
// address starting `http://` or `https://`, so that is all this finds: linkify's grammar for
// bare domains, emails and every TLD was ~10 KB gzip of addresses we'd refuse anyway. Where an
// address ends follows linkify 4's rules for scheme URLs, so links come out as they did.
// The alias covers every import of `linkifyjs` in the admin, so a dependency added later that
// imports it gets this too: one using other exports fails the build on the missing one, but one
// calling `find` for bare domains or emails would silently find none. Check before adding one.

type Token = { type: string; value: string; isLink: boolean; href: string; start: number; end: number; toObject: () => Token };

const SCHEME = /https?:\/\//gi;
// An address can't end on these, though it runs on past them: `x.html).` links `x.html`.
const TRAILING = new Set("'.,:;!?%\"<>{}[]()（）「」『』＜＞");
const OPENS = "{[(<（「『＜";
const CLOSES = "}])>）」』＞";
// Whitespace, as linkify reads it, and `・` end an address outright.
const END = /[\s・]/;

/** Where the address whose scheme ends at `from` stops, or -1 if nothing after the scheme
 * makes it one. linkify's state machine, one character at a time: a closing bracket counts
 * only when it closes the one open bracket, and the address ends at its last character that
 * isn't trailing punctuation. One pass, so a long run of brackets costs no more than letters. */
function addressEnd(text: string, from: number): number {
  const first = text[from];
  // `%` may start the path, though it can't end one.
  if (first === undefined || END.test(first) || (TRAILING.has(first) && first !== "%")) return -1;
  let end = from + 1;
  let open = -1; // the bracket pair open, or -1 for none
  for (let i = from + 1; i < text.length; i++) {
    const c = text[i];
    if (END.test(c)) break;
    if (open >= 0 && c === CLOSES[open]) open = -1;
    else if (open < 0 && OPENS.includes(c)) {
      open = OPENS.indexOf(c);
      continue;
    } else if (TRAILING.has(c)) continue;
    end = i + 1;
  }
  return end;
}

/** Whether the scheme at `at` starts a word, as linkify splits them: `xhttps://` and
 * `1https://` are words of their own, but digits after a non-ASCII letter or an emoji belong to
 * it, so `日1https://` starts one. */
function wordStart(text: string, at: number): boolean {
  let i = at;
  while (i > 0 && text[i - 1] >= "0" && text[i - 1] <= "9") i--;
  const before = [...text.slice(Math.max(0, i - 2), i)].at(-1) ?? "";
  // Without the `u` flag `[a-z]` stays ASCII under `i`: `ſ` and the Kelvin sign don't fold into it.
  if (/[a-z]/i.test(before)) return false;
  return i === at || (/[\p{L}\p{Emoji}]/u.test(before) && !/[#*]/.test(before));
}

function token(type: string, value: string, start: number): Token {
  const t = { type, value, isLink: type === "url", href: value, start, end: start + value.length } as Token;
  t.toObject = () => t;
  return t;
}

export function find(text: string): Token[] {
  const out: Token[] = [];
  SCHEME.lastIndex = 0;
  for (let m; (m = SCHEME.exec(text)); ) {
    if (!wordStart(text, m.index)) continue;
    const end = addressEnd(text, SCHEME.lastIndex);
    if (end < 0) continue;
    out.push(token("url", text.slice(m.index, end), m.index));
    SCHEME.lastIndex = end;
  }
  return out;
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
