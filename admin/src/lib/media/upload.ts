import { upload } from "#lib/api/client.ts";
import { ApiError } from "#lib/api/errors.ts";
import { editorFor } from "#lib/fields/registry.ts";
import { t } from "#lib/i18n/t.ts";
import { errorText, fieldAccess, held, heldRequest, type Field, type Schema } from "#lib/session.svelte.ts";

/** The parts of a collection's `upload` option the library reads (`tachyon-core/src/uploads.rs`). */
export type UploadOptions = {
  mimeTypes?: string[];
  /** Bytes; unset, the instance's own limit applies, which only the server knows. */
  filesizeLimit?: number | null;
  bulkUpload?: boolean;
  pasteURL?: boolean | { allowList: unknown[] };
  imageSizes?: { name: string }[];
  adminThumbnail?: string | null;
  displayPreview?: boolean;
  hideFileInputOnCreate?: boolean;
  hideRemoveFile?: boolean;
  /** Unset is the server's default, true. */
  crop?: boolean;
  /** Unset is the server's default, true. */
  focalPoint?: boolean;
  /** Unset is the server's default, true. */
  filesRequiredOnCreate?: boolean;
};
type File_ = { name: string; type: string; size: number };
type Doc = Record<string, unknown>;

export const uploadOf = (schema: Schema): UploadOptions | undefined => (schema.upload ?? undefined) as UploadOptions | undefined;

const numbers = new Intl.NumberFormat("en", { maximumFractionDigits: 1 });

/** Bytes as people say them, in the decimal units the server's config uses. */
export function fileSize(bytes: number): string {
  // Exact while the units would round two near sizes alike (1,001 and 1,000 both "1 KB").
  if (bytes < 10_000) return t("media.bytes", { count: bytes, n: numbers.format(bytes) });
  if (bytes < 1e6) return t("media.kb", { n: numbers.format(bytes / 1e3) });
  return bytes < 1e9 ? t("media.mb", { n: numbers.format(bytes / 1e6) }) : t("media.gb", { n: numbers.format(bytes / 1e9) });
}

const megabytes = new Intl.NumberFormat("en", { maximumFractionDigits: 6 });

/** Bytes in MB to the byte, as a size filter is typed. */
export const inMB = (bytes: number): string => t("media.mb", { n: megabytes.format(bytes / 1e6) });

// As the server reads a type: without parameters, in lower case.
const essence = (mime: string) => mime.split(";")[0].trim().toLowerCase();

/** Whether `mime` is one of `patterns` (a whole type such as image, any, or exact), as the server's `mime_allowed`. */
function allowed(patterns: string[], mime: string): boolean {
  const m = essence(mime);
  return (
    !patterns.length ||
    patterns.some((raw) => {
      const p = essence(raw);
      return p.endsWith("/*") ? p === "*/*" || m.split("/")[0] === p.slice(0, -2) : p === "*" || p === m;
    })
  );
}

/** Why `file` can't go to a collection with `u`, checked before sending; `null` when it can.
 * The server checks again, by the bytes, so this only spares a wasted upload. */
export function checkFile(file: File_, u: UploadOptions): string | null {
  const types = u.mimeTypes ?? [];
  // An empty type is one the browser couldn't name: the server's sniffing settles it.
  if (file.type && !allowed(types, file.type)) {
    return t("media.wrongType", { name: file.name, type: essence(file.type), types: types.join(", ") });
  }
  if (u.filesizeLimit != null && file.size > u.filesizeLimit) {
    return t("media.tooBig", { name: file.name, size: fileSize(file.size), limit: fileSize(u.filesizeLimit) });
  }
  return null;
}

/** A field each file is asked for, at its data path (`meta.source` inside a group). */
export type Asked = { path: string; field: Field };

// Lists get their rows on the edit screen; a file isn't held back for them.
const LISTS = new Set(["array", "blocks"]);

/** The fields each file is asked for before it uploads: required ones with no default that
 * the caller may set, and an editor to set them with, inside named groups and tabs too. */
export function askedFields(schema: Schema): Asked[] {
  const walk = (fields: Field[], prefix: string): Asked[] =>
    fields.flatMap((f) => {
      const at = (name: string) => (prefix ? `${prefix}.${name}` : name);
      if (f.type === "row" || f.type === "collapsible") return walk(f.fields ?? [], prefix);
      if (f.type === "tabs") return (f.tabs ?? []).flatMap((tab) => walk(tab.fields, tab.name ? at(tab.name) : prefix));
      if (!f.name) return [];
      if (f.type === "group") return walk(f.fields ?? [], at(f.name));
      const path = at(f.name);
      const asked = f.required && f.default === undefined && !LISTS.has(f.type) && fieldAccess(schema.slug, path).create && editorFor(f);
      return asked ? [{ path, field: f }] : [];
    });
  return walk(schema.fields, "");
}

/** Values kept by data path, as the document holds them: `meta.source` inside `meta`. */
export function nested(values: Record<string, unknown>): Doc {
  const out: Doc = {};
  for (const [path, v] of Object.entries(values)) {
    const keys = path.split(".");
    let at = out;
    for (const k of keys.slice(0, -1)) at = (at[k] ??= {}) as Doc;
    at[keys.at(-1)!] = v;
  }
  return out;
}

// The types the server makes sizes from (`tachyon-media/src/image/sizes.rs`); others never get them.
const SIZED = ["image/jpeg", "image/png", "image/tiff", "image/bmp", "image/vnd.microsoft.icon", "image/x-icon", "image/webp", "image/avif", "image/gif"];

/** Whether the server makes sizes from, crops and sets a focal point on a file of type `mime`. */
export const sized = (mime: unknown): boolean => SIZED.includes(String(mime ?? ""));

/** Whether `doc`'s sizes are still being made: an image they're made from, whose thumbnail
 * size (the admin's, else the first) is still `null`. The server writes each size as `null`
 * with a new file, and the job replaces it, with nulls inside for a size it skipped (one
 * bigger than the image, say), so a skipped size never reads as waiting. */
export function processing(doc: Doc, u: UploadOptions): boolean {
  const size = u.adminThumbnail ?? u.imageSizes?.[0]?.name;
  const sizes = doc.sizes;
  if (!size || !sized(doc.mimeType) || !sizes || typeof sizes !== "object") return false;
  return (sizes as Record<string, unknown>)[size] === null;
}

/** Why an upload failed, in the server's words where it gave them. */
export function refusal(e: unknown): string {
  if (e instanceof DOMException && e.name === "AbortError") return t("media.cancelled");
  if (e instanceof ApiError && e.errors.length) {
    // What's said of the file or of an image edit is said of the thing in hand.
    const own = (p: string) => p === "file" || p.startsWith("file.") || p === "uploadEdits" || p.startsWith("uploadEdits.");
    return e.errors.map((x) => (own(x.path) ? x.message : `${x.path}: ${x.message}`)).join("; ");
  }
  return errorText(e).text;
}

/** Sends `file` with `data` as its other fields: a new document, or with `id` the file that
 * replaces document `id`'s (a multipart PATCH). The answer waits for its sizes (R19). Held
 * over a re-sign-in if the session died, and then sent again whole. */
export const sendFile = (
  slug: string,
  file: File,
  data: Doc,
  opts: { onProgress: (loaded: number, total: number) => void; signal?: AbortSignal; onHold?: () => void; id?: string; headers?: () => Promise<Record<string, string>> },
) => {
  const path = opts.id ? `/api/${slug}/${encodeURIComponent(opts.id)}` : `/api/${slug}`;
  return held(
    async () => {
      const headers = await opts.headers?.();
      const form = new FormData();
      form.append("_data", JSON.stringify(data));
      form.append("file", file);
      return upload<Doc>(`${path}?wait=true`, form, opts.onProgress, opts.signal, { method: opts.id ? "PATCH" : "POST", headers });
    },
    path,
    opts,
  );
};

/** Has the server fetch `url` as a new file, with `data` as its other fields. */
export const sendUrl = (slug: string, url: string, data: Doc) =>
  heldRequest<Doc>("POST", `/api/${slug}`, { query: { wait: true }, json: { ...data, file: { url } } });
