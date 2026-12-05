import { t } from "#lib/i18n/t.ts";
import type { Field } from "#lib/session.svelte.ts";

type Obj = Record<string, unknown>;

/** Only whitespace, as the server's `trim` sees it: Unicode White_Space, which (unlike JS `trim`)
 * leaves out U+FEFF. */
const blankText = (s: string): boolean => /^\p{White_Space}*$/u.test(s);

/** Fields whose value is a list, where an empty one means nothing was chosen (the server's `is_list`). */
const isList = (f: Field): boolean =>
  (["text", "number", "relationship", "upload"].includes(f.type) && !!f.hasMany) ||
  (f.type === "select" && !!f.multiple) ||
  f.type === "array" ||
  f.type === "blocks";

/** Rich text holding nothing typed: no nodes, or only paragraphs of whitespace and line breaks. */
export function emptyRichText(v: unknown): boolean {
  const content = (v as Obj | null)?.content;
  if (!Array.isArray(content)) return true;
  return content.every((n: Obj) => {
    if (n?.type !== "paragraph") return false;
    if (!Array.isArray(n.content)) return true;
    return n.content.every((i: Obj) => i?.type === "hardBreak" || (i?.type === "text" && (typeof i.text !== "string" || blankText(i.text))));
  });
}

// What the server's `is_email` refuses besides its shape: whitespace, controls, every format
// character (Unicode 16.0), characters that show as nothing, and `<`, `>`, `"`. Code point
// ranges, not a character class, since some of them are combining marks.
const unsafeRanges = [
  [0xad, 0xad], [0x34f, 0x34f], [0x600, 0x605], [0x61c, 0x61c], [0x6dd, 0x6dd], [0x70f, 0x70f],
  [0x890, 0x891], [0x8e2, 0x8e2], [0x115f, 0x1160], [0x17b4, 0x17b5], [0x180b, 0x180f],
  [0x200b, 0x200f], [0x202a, 0x202e], [0x2060, 0x2064], [0x2066, 0x206f], [0x2800, 0x2800],
  [0x3164, 0x3164], [0xfe00, 0xfe0f], [0xfeff, 0xfeff], [0xffa0, 0xffa0], [0xfff9, 0xfffb],
  [0x110bd, 0x110bd], [0x110cd, 0x110cd], [0x13430, 0x1343f], [0x16fe4, 0x16fe4],
  [0x1bca0, 0x1bca3], [0x1d173, 0x1d17a], [0xe0000, 0xe007f], [0xe0100, 0xe01ef],
];
const unsafeInEmail = (s: string): boolean =>
  /[\p{White_Space}\p{Cc}<>"]/u.test(s) ||
  [...s].some((c) => {
    const p = c.codePointAt(0) as number;
    return unsafeRanges.some(([lo, hi]) => p >= lo && p <= hi);
  });

/** As the server's `is_email`: one last `@`, a dotted domain, at most 254 bytes. */
function isEmail(s: string): boolean {
  const at = s.lastIndexOf("@");
  const [local, domain] = [s.slice(0, at), s.slice(at + 1)];
  return (
    at > 0 &&
    new TextEncoder().encode(s).length <= 254 &&
    !local.includes("@") &&
    !unsafeInEmail(s) &&
    domain.includes(".") &&
    !domain.startsWith(".") &&
    !domain.endsWith(".")
  );
}

/** As the server's `is_web_url`: http or https, with a host. */
function isWebUrl(s: string): boolean {
  const u = URL.parse(s);
  return !!u && (u.protocol === "http:" || u.protocol === "https:") && u.hostname !== "";
}

function rows(f: Field, n: number): string | null {
  const [min, max] = [f.minRows as number | undefined, f.maxRows as number | undefined];
  if (min != null && n < min) return t("check.minRows", { count: min });
  if (max != null && n > max) return t("check.maxRows", { count: max });
  return null;
}

/** One value of a text, textarea, number, email or URL field. Lengths are in code points, as
 * the server counts characters. A value of the wrong type is left for the server. */
function scalar(f: Field, v: unknown): string | null {
  switch (f.type) {
    case "text":
    case "textarea": {
      if (typeof v !== "string") return null;
      const [len, min, max] = [[...v].length, f.minLength as number | undefined, f.maxLength as number | undefined];
      if (min != null && len < min) return t("check.minLength", { min });
      if (max != null && len > max) return t("check.maxLength", { max });
      return null;
    }
    case "number": {
      if (typeof v !== "number") return null;
      const [min, max] = [f.min as number | undefined, f.max as number | undefined];
      if (f.integer && !Number.isInteger(v)) return t("check.integer");
      if (min != null && v < min) return t("check.min", { min });
      if (max != null && v > max) return t("check.max", { max });
      return null;
    }
    case "email":
      return typeof v === "string" && !isEmail(v) ? t("check.email") : null;
    case "url":
      return typeof v === "string" && !isWebUrl(v) ? t("check.url") : null;
    default:
      return null;
  }
}

/** Why `value` would be refused by the server, in its words, or `null`: only the checks that
 * save a round trip (D13). The server's answer always wins. `required` is skipped on a draft
 * save, as the server skips it; everything else is checked either way. */
export function clientCheck(field: Field, value: unknown, { draft }: { draft: boolean }): string | null {
  const blank =
    value == null ||
    (typeof value === "string" && blankText(value)) ||
    (Array.isArray(value) && !value.length && isList(field)) ||
    (field.type === "richText" && emptyRichText(value));
  if (field.required && !draft && blank) return t("check.required");
  if (value == null) return null;
  if (!Array.isArray(value)) return scalar(field, value);
  if (!isList(field)) return null;
  const many = field.type === "text" || field.type === "number";
  return rows(field, value.length) ?? (many ? value.reduce<string | null>((e, v) => e ?? scalar(field, v), null) : null);
}
