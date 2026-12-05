/** A filter in the API's shape: conditions by field and operator, grouped with `and` / `or`. */
export type Where = { and?: Where[]; or?: Where[] } | Record<string, Record<string, unknown>>;

/** The query parameters of an API read. Any other parameter (`after`, …) goes in as is. */
export type Query = {
  where?: Where;
  sort?: string;
  page?: number;
  limit?: number;
  depth?: number;
  count?: boolean;
  draft?: boolean;
  select?: Record<string, true>;
  joins?: Record<string, { page: number }>;
  [param: string]: unknown;
};

/** `q` in the bracket syntax the server parses: `where[or][0][title][like]=x`. */
export function encodeQuery(q: Query): string {
  const out: string[] = [];
  const walk = (key: string, value: unknown, group: boolean) => {
    if (value === undefined || value === null) return;
    if (Array.isArray(value) && group) value.forEach((v, i) => walk(`${key}[${i}]`, v, false));
    // The server reads a list (`in`, `not_in`) as comma-separated text, so a value can't hold a comma.
    else if (Array.isArray(value)) out.push(`${key}=${value.map((v) => encodeURIComponent(String(v))).join(",")}`);
    else if (typeof value === "object")
      for (const [k, v] of Object.entries(value)) walk(`${key}[${encodeURIComponent(k)}]`, v, k === "and" || k === "or");
    else out.push(`${key}=${encodeURIComponent(String(value))}`);
  };
  for (const [k, v] of Object.entries(q)) walk(encodeURIComponent(k), v, false);
  return out.join("&");
}
