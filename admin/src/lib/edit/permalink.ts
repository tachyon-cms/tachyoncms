import { dataFields } from "#lib/schema/data-fields.ts";
import type { Field } from "#lib/session.svelte.ts";

/** Every byte but letters, digits and `-._~` as `%XX`, so a value stays one path segment:
 * the server's `percent_encode`. */
const encode = (s: string) => encodeURIComponent(s).replace(/[!'()*]/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`);

/** Whether `url`'s path has a `.` or `..` segment, `%2e` read as `.`: `has_dot_segment`. */
const dotSegment = (url: string) =>
  url
    .split(/[?#]/)[0]
    .split("/")
    .some((seg) => {
      const s = seg.toLowerCase().replaceAll("%2e", ".");
      return s === "." || s === "..";
    });

/** Where a document with `values` lives (R29): `url` with each `{name}` filled from a stored
 * top-level text or slug field, percent-encoded as one segment. `null` when a placeholder's
 * value is empty or missing, names no such field, a `{` isn't closed, or the result has a
 * `.` or `..` segment. The server's `link_url`; the shared fixtures hold the two together. */
export function fillUrl(fields: Field[], url: string, values: Record<string, unknown>): string | null {
  const fillable = new Set(
    dataFields(fields)
      .filter((f) => (f.type === "text" || f.type === "slug") && !f.virtual && !f.computed)
      .map((f) => f.name),
  );
  let out = "";
  let rest = url;
  for (let open = rest.indexOf("{"); open >= 0; open = rest.indexOf("{")) {
    const close = rest.indexOf("}", open);
    if (close < 0) return null;
    const name = rest.slice(open + 1, close);
    const value = values[name];
    if (!fillable.has(name) || typeof value !== "string" || !value) return null;
    try {
      out += rest.slice(0, open) + encode(value);
    } catch {
      // A lone surrogate can't be encoded; the server never holds one.
      return null;
    }
    rest = rest.slice(close + 1);
  }
  out += rest;
  return dotSegment(out) ? null : out;
}
