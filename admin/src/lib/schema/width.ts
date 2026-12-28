/** A positive width in pixels, or a percentage up to 100, as the server's `is_size`
 * (`tachyon-core/src/schema.rs`): digits with an optional fraction, no signs, exponents or
 * bare dots. */
export function isSize(width: string): boolean {
  const m = /^(\d+(?:\.\d+)?)(%|px)$/.exec(width);
  const v = m ? Number(m[1]) : 0;
  return !!m && Number.isFinite(v) && v > 0 && (m[2] === "px" || v <= 100);
}

/** A field's `admin.width` when it's a size, else nothing. The admin writes it into a style
 * attribute, so anything else could add declarations of its own. */
export const sizeOf = (width: unknown): string | undefined => (typeof width === "string" && isSize(width) ? width : undefined);
