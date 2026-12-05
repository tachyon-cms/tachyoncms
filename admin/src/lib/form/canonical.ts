type Obj = Record<string, unknown>;

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** `v` as JSON with every object's keys sorted, so two values that differ only in key order
 * read the same. An `undefined` property is left out, as if absent, and `undefined` itself
 * reads as `null`: none of the three is a value. */
export const canonicalJson = (v: unknown): string =>
  JSON.stringify(v ?? null, (_, x: unknown) =>
    isObj(x) ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) : x,
  );

export const hooks = {
  /** What the rich text field at data path `path` holds, to compare and to send, given the
   * form's value. The rich text step makes it the stored JSON until the user's first change
   * (D17); until then the value is taken as it is. */
  richTextValue: (_path: string, value: unknown): unknown => value,
};
