export type Part = { kind: "same" | "del" | "ins"; text: string };
export const MAX_WORDS = 5000;
export const MAX_CELLS = 4_000_000;

// Tokens are words (punctuation attached) and whitespace runs. Whitespace compares by class, so a
// changed run of spaces is no change, but a new paragraph is. NBSP is \s, so it compares as a space.
const tokens = (s: string) => s.match(/\S+|\s+/gu) ?? [];
const isSpace = (w: string) => /^\s/u.test(w);
// A paragraph break (two or more newlines) differs from a space or a single line break.
const key = (w: string) => (isSpace(w) ? (/\n[^\S\n]*\n/u.test(w) ? "\n\n" : " ") : w);
const part = (kind: Part["kind"], text: string): Part => ({ kind, text });

function lcs(x: string[], y: string[]): Part[] {
  const n = x.length, m = y.length, w = m + 1;
  const kx = x.map(key), ky = y.map(key);
  const t = new Uint16Array((n + 1) * w); // t[i*w+j]: LCS length of x[i..] and y[j..]
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--)
      t[i * w + j] = kx[i] === ky[j] ? t[(i + 1) * w + j + 1] + 1 : Math.max(t[(i + 1) * w + j], t[i * w + j + 1]);
  const out: Part[] = [];
  let i = 0, j = 0;
  while (i < n && j < m) {
    if (kx[i] === ky[j]) { out.push(part("same", y[j++])); i++; }
    else if (t[(i + 1) * w + j] >= t[i * w + j + 1]) out.push(part("del", x[i++]));
    else out.push(part("ins", y[j++]));
  }
  while (i < n) out.push(part("del", x[i++]));
  while (j < m) out.push(part("ins", y[j++]));
  return out;
}

export function wordDiff(a: string, b: string): Part[] | null {
  const x = tokens(a), y = tokens(b);
  const words = (t: string[]) => t.reduce((n, w) => n + (isSpace(w) ? 0 : 1), 0);
  if (words(x) > MAX_WORDS || words(y) > MAX_WORDS) return null;
  let p = 0;
  while (p < x.length && p < y.length && key(x[p]) === key(y[p])) p++;
  let s = 0;
  while (s < x.length - p && s < y.length - p && key(x[x.length - 1 - s]) === key(y[y.length - 1 - s])) s++;
  const xm = x.slice(p, x.length - s), ym = y.slice(p, y.length - s);
  // shortcut: past MAX_CELLS the changed middle is one delete and one insert; a finer diff of two
  // long, mostly different texts would need a linear-space algorithm (Myers with a middle snake).
  const mid = xm.length * ym.length > MAX_CELLS
    ? [...xm.map((t) => part("del", t)), ...ym.map((t) => part("ins", t))]
    : lcs(xm, ym);
  const all = [...y.slice(0, p).map((t) => part("same", t)), ...mid, ...y.slice(y.length - s).map((t) => part("same", t))];
  // Whitespace "same" between two changes joins them, so mostly-different text reads as one
  // replacement; whitespace next to a real "same" stays.
  const changed = (q?: Part) => !!q && q.kind !== "same";
  const merged: Part[] = [];
  let dels = "", inss = "";
  const flush = () => {
    if (dels) merged.push(part("del", dels));
    if (inss) merged.push(part("ins", inss));
    dels = inss = "";
  };
  all.forEach((q, i) => {
    if (q.kind === "same" && !(isSpace(q.text) && changed(all[i - 1]) && changed(all[i + 1]))) {
      flush();
      const last = merged[merged.length - 1];
      if (last?.kind === "same") last.text += q.text;
      else merged.push({ ...q });
      return;
    }
    if (q.kind === "ins") inss += q.text;
    else { dels += q.text; if (q.kind === "same") inss += q.text; }
  });
  flush();
  return merged;
}
