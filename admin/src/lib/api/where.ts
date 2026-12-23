/** A filter in the API's shape: conditions by field and operator, grouped with `and` / `or`. */
export type Where = { and?: Where[]; or?: Where[] } | Record<string, Record<string, unknown>>;

type JoinOptions = { limit?: number; page?: number; sort?: string; where?: Where; count?: boolean };

/** The query parameters the API takes (`tachyon-api/src/params.rs`), so a typo fails to compile. */
export type Query = {
  where?: Where;
  sort?: string;
  page?: number;
  limit?: number;
  after?: string;
  depth?: number;
  count?: boolean;
  draft?: boolean;
  /** `collection.field`: a list narrowed to what that link field's `filterOptions` takes. */
  linkedFrom?: string;
  select?: Record<string, boolean>;
  populate?: Record<string, Record<string, true>>;
  joins?: false | Record<string, JoinOptions>;
  format?: "json" | "html" | "markdown" | "text";
  autosave?: boolean;
  wait?: boolean;
  skipUnchanged?: boolean;
  /** A shared file's document, on its file routes. */
  id?: string;
  /** Where a deleted folder's contents go. */
  moveContentsTo?: string;
  /** The two versions a diff compares. */
  from?: string;
  to?: string;
  /** The documents an access report answers for. */
  ids?: string[];
};

/** `q` in the bracket syntax the server parses: `where[or][0][title][like]=x`. */
export function encodeQuery(q: Query): string {
  const out: string[] = [];
  // encodeURIComponent throws on a lone surrogate; toWellFormed makes it U+FFFD.
  const enc = (v: unknown) => encodeURIComponent(String(v).toWellFormed());
  const walk = (key: string, value: unknown, group: boolean) => {
    if (value === undefined || value === null) return;
    if (Array.isArray(value) && group) value.forEach((v, i) => walk(`${key}[${i}]`, v, false));
    // The server reads a list (`in`, `not_in`) as comma-separated text, so a value can't hold a comma.
    else if (Array.isArray(value)) out.push(`${key}=${value.map(enc).join(",")}`);
    else if (typeof value === "object")
      for (const [k, v] of Object.entries(value)) walk(`${key}[${enc(k)}]`, v, k === "and" || k === "or");
    else out.push(`${key}=${enc(value)}`);
  };
  for (const [k, v] of Object.entries(q)) walk(enc(k), v, false);
  return out.join("&");
}
