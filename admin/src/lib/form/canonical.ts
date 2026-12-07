type Obj = Record<string, unknown>;

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** `v` as JSON with every object's keys sorted, so two values that differ only in key order
 * read the same. An `undefined` property is left out, as if absent, and `undefined` itself
 * reads as `null`: none of the three is a value. */
export const canonicalJson = (v: unknown): string =>
  JSON.stringify(v ?? null, (_, x: unknown) =>
    isObj(x) ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) : x,
  );
