import { request } from "#lib/api/client.ts";
import { ApiError } from "#lib/api/errors.ts";
import type { Query } from "#lib/api/where.ts";
import { t } from "#lib/i18n/t.ts";
import { locksText } from "#lib/locks/text.ts";
import { errorText, session } from "#lib/session.svelte.ts";
import { limited } from "./folders.ts";

/** A document a bulk action works on, and the title a summary names it by. */
export type Item = { id: string; title: string };
export type Result<T> = { ok: true; value: T } | { ok: false; error: unknown };
/** What a bulk action did: the ones it changed, and each one it couldn't with the reason (and
 * the server's `code`, request ID and field errors, when it answered). A publish stopped by a
 * document someone is editing leaves the rest `held`, neither done nor failed (P16, P25). */
export type Outcome = {
  done: Item[];
  // `named`: the reason starts with a holder's name, whose capital stays in a sentence.
  failed: { item: Item; reason: string; named?: true; code?: string; requestId?: string; errors?: { path: string; message: string }[] }[];
  held?: Item[];
};
export type Kind = "trash" | "restore" | "publish" | "unpublish" | "move" | "delete" | "purge";

/** At most this many writes at once (D16), so a big selection doesn't swamp the server. */
const AT_ONCE = 4;
/** What `POST /api/publish-batch` takes in one call. */
const BATCH = 100;
/** The most "Select all" gathers (D16). */
export const MAX_MATCHING = 1000;

const stopped = () => new DOMException("Stopped before it was sent.", "AbortError");

/** `fn` over `items`, at most `n` at a time, each result in order; one failing doesn't stop
 * the rest. Once `signal` fires no new item starts (each left fails); those under way finish. */
export const pool = <T, R>(items: T[], n: number, fn: (item: T) => Promise<R>, signal?: AbortSignal): Promise<Result<R>[]> =>
  limited(items, n, (x) =>
    signal?.aborted
      ? Promise.resolve<Result<R>>({ ok: false, error: stopped() })
      : fn(x).then(
          (value): Result<R> => ({ ok: true, value }),
          (error: unknown): Result<R> => ({ ok: false, error }),
        ),
  );

type Progress = (done: number) => void;

/** `send` for each item, four at a time, sorted into done and failed; `onProgress` hears how
 * many have finished. */
async function each(items: Item[], send: (i: Item) => Promise<unknown>, onProgress?: Progress, signal?: AbortSignal): Promise<Outcome> {
  let finished = 0;
  const results = await pool(items, AT_ONCE, (i) => send(i).finally(() => onProgress?.(++finished)), signal);
  return sort(items, results);
}

function sort(items: Item[], results: Result<unknown>[]): Outcome {
  const out: Outcome = { done: [], failed: [] };
  results.forEach((r, k) => {
    if (r.ok) out.done.push(items[k]);
    else out.failed.push({ item: items[k], ...why(r.error) });
  });
  return out;
}

/** "Ana is editing it" for a 423's `lockedBy`, marked `named` so the name keeps its capital;
 * "Someone is editing it" when the name is withheld [B1]. With no token of its own, the bar is
 * refused for the signed-in user's other tab too. */
const editing = (by: unknown): { reason: string; named?: true } => {
  const b = typeof by === "object" && by ? (by as { id?: unknown; name?: unknown }) : {};
  if (b.id !== undefined && b.id === session.me?.id) return { reason: t("locks.otherTab") };
  const name = typeof b.name === "string" ? b.name.trim() : "";
  return name ? { reason: t("locks.editingIt", { name }), named: true } : { reason: t("locks.editingIt", { name: t("locks.someone") }) };
};
const isLocked = (e: unknown): e is ApiError => e instanceof ApiError && e.status === 423;
const reason = (e: unknown) => (e instanceof DOMException && e.name === "AbortError" ? t("bulk.stopped") : errorText(e).text);
const why = (e: unknown) => ({
  ...(isLocked(e) ? editing(e.extra.lockedBy) : { reason: reason(e) }),
  code: e instanceof ApiError ? e.code : undefined,
  requestId: e instanceof ApiError ? e.requestId : undefined,
  ...(e instanceof ApiError && e.errors.length ? { errors: e.errors } : {}),
});

const doc = (slug: string, id: string) => `/api/${slug}/${encodeURIComponent(id)}`;

/** A write that asks not to land on a document someone else is editing (R10). The bar holds
 * no lock token, so any live lock refuses it; a refusal loads the words that say who. */
const write = (method: string, path: string, json?: unknown) =>
  request(method, path, { json, headers: { "tachyon-if-not-locked": "true" } }).catch(async (e: unknown) => {
    if (isLocked(e)) await locksText();
    throw e;
  });

/** Moves one to the Trash unless someone is editing it: a list row's or tile's own Trash (D10). */
export const trashOne = (slug: string, id: string) => write("DELETE", doc(slug, id));

/** A refusal's banner text: "Ana is editing it." for a 423, as the bulk summary says it. */
export const refusalText = (e: unknown): string => (isLocked(e) ? editing(e.extra.lockedBy).reason.replace(/\.?$/, ".") : errorText(e).text);

/** Moves each to the Trash, or deletes it where there's none (users). With `gone`, one
 * already deleted (404) counts as done; a trash leaves it failed, so Undo won't touch it. */
export const trash = (slug: string, items: Item[], onProgress?: Progress, signal?: AbortSignal, gone = false) =>
  each(
    items,
    (i) =>
      // Users have no locks [B3], so their delete is sent as it always was.
      (gone ? request("DELETE", doc(slug, i.id)) : write("DELETE", doc(slug, i.id))).catch((e: unknown) => {
        if (!gone || !(e instanceof ApiError) || e.status !== 404) throw e;
      }),
    onProgress,
    signal,
  );

/** Brings each back from the Trash: Undo passes only the ones the trash moved. A refusal's
 * reason is its first error, since its title ("Validation failed") says nothing (D8). */
export async function restore(slug: string, items: Item[], onProgress?: Progress, signal?: AbortSignal): Promise<Outcome> {
  const out = await each(items, (i) => request("POST", `/api/${slug}/trash/${encodeURIComponent(i.id)}/restore`), onProgress, signal);
  // Raw, prefix and all: R2's tags are RestoreProblem's, and parsing here would pull refusals.ts into the list chunk.
  for (const f of out.failed) if (f.errors) f.reason = f.errors[0].message;
  return out;
}

/** Deletes each from the Trash for good. Only the Trash calls it, with the Trash's code loaded. */
export async function purge(slug: string, items: Item[], onProgress?: Progress, signal?: AbortSignal): Promise<Outcome> {
  // Imported here, so the other lists' chunk doesn't carry the Trash's text.
  const { purgeOne } = await import("#lib/trash/trash.ts");
  return each(items, (i) => purgeOne(slug, i.id), onProgress, signal);
}

/** Takes each one's published copy down. */
export const unpublish = (slug: string, items: Item[], onProgress?: Progress, signal?: AbortSignal) =>
  each(items, (i) => write("POST", `${doc(slug, i.id)}/unpublish`), onProgress, signal);

/** Files each in `folder`, or at the top level for null. Only `folder` is sent, so nothing
 * else anyone changed meanwhile is touched. */
export const move = (slug: string, items: Item[], folder: string | null, onProgress?: Progress, signal?: AbortSignal) =>
  each(items, (i) => write("PATCH", doc(slug, i.id), { folder }), onProgress, signal);

/** Publishes in batches of 100, which also publishes drafts that link each other. A batch is
 * all or nothing, so one refused for what's in it (a 403 naming its entries, or any 4xx but
 * 401, 403, 408 and 429) is published one by one instead, and each refusal there names its
 * own reason. One refused for who's asking, or that failed on the server's side or on the
 * way, would fail each single publish too, so the whole chunk fails with that one reason.
 * One refused because someone is editing an entry (423) is never sent one by one, which would
 * publish the rest unasked (P16): those entries fail, and the batch stops there, the rest of
 * it and every later chunk `held` for "Publish the others" (P25). */
export async function publish(slug: string, items: Item[], onProgress?: Progress, signal?: AbortSignal): Promise<Outcome> {
  const out: Outcome = { done: [], failed: [] };
  for (let at = 0; at < items.length; at += BATCH) {
    const chunk = items.slice(at, at + BATCH);
    if (signal?.aborted) {
      out.failed.push(...chunk.map((item) => ({ item, reason: t("bulk.stopped") })));
      continue;
    }
    try {
      await write("POST", "/api/publish-batch", { documents: chunk.map((i) => ({ collection: slug, id: i.id })) });
      out.done.push(...chunk);
      onProgress?.(at + chunk.length);
    } catch (e) {
      if (isLocked(e)) {
        const entries = Array.isArray(e.extra.entries) ? (e.extra.entries as { index?: unknown; lockedBy?: unknown }[]) : [];
        const locked = new Map(entries.map((x) => [x?.index, x?.lockedBy]));
        // Without entries naming the chunk's own, the whole chunk is refused, so Publish the others can't loop.
        const named = chunk.some((_, k) => locked.has(k));
        const rest: Item[] = [];
        chunk.forEach((item, k) => {
          if (!named || locked.has(k)) out.failed.push({ item, code: e.code, requestId: e.requestId, ...editing(named ? locked.get(k) : e.extra.lockedBy) });
          else rest.push(item);
        });
        const held = [...rest, ...items.slice(at + BATCH)];
        if (held.length) out.held = held;
        return out;
      }
      // A 403 naming the entries is about those documents (an owner or a rule), so the rest
      // may still publish; a bare one, a 401, a timeout or a rate limit is about the caller.
      const forContent =
        e instanceof ApiError &&
        e.status >= 400 &&
        e.status < 500 &&
        ![401, 408, 429].includes(e.status) &&
        (e.status !== 403 || !!e.documents);
      if (!forContent) {
        out.failed.push(...chunk.map((item) => ({ item, ...why(e) })));
        onProgress?.(at + chunk.length);
        continue;
      }
      const one = await each(chunk, (i) => write("POST", `${doc(slug, i.id)}/publish`, {}), (n) => onProgress?.(at + n), signal);
      out.done.push(...one.done);
      out.failed.push(...one.failed);
    }
  }
  return out;
}

/** Undoes a click on a box that can't be changed now. A click clears `indeterminate` before
 * the change is heard, so a page box's partial state is put back too. */
export function undoChange(box: { checked: boolean; indeterminate: boolean }, partial?: boolean): void {
  box.checked = !box.checked;
  if (partial !== undefined) box.indeterminate = partial;
}

/** Every document `query` matches (the list's search, filters, tab and folder), read 100 at a
 * time from `path` (the list's route, or the Trash's), or "too-many" past `max` (D16).
 * `query.select` should name `id` and the title. */
export async function allMatching(path: string, query: Query, max = MAX_MATCHING, signal?: AbortSignal): Promise<({ id: string } & Record<string, unknown>)[] | "too-many"> {
  // By ID, as a document added or removed meanwhile shifts the pages and one can come round again.
  const out = new Map<string, { id: string } & Record<string, unknown>>();
  const select = query.select ?? { id: true };
  for (let page = 1; ; page++) {
    const a = await request<{ docs: ({ id: string } & Record<string, unknown>)[]; totalDocs: number }>("GET", path, {
      query: { ...query, depth: 0, select, page, limit: BATCH, count: true },
      signal,
    });
    if (a.totalDocs > max) return "too-many";
    for (const d of a.docs) out.set(d.id, d);
    if (a.docs.length < BATCH || out.size >= a.totalDocs) return [...out.values()];
  }
}

/** "Spring sale (you can only trash your own posts)": the reason made to sit in a sentence. */
export const failure = ({ item, reason, named }: Outcome["failed"][number]): string =>
  t("bulk.failure", { title: item.title, reason: named ? reason : inSentence(reason) });

/** A server sentence made to sit inside another: no full stop, and lowercased only where the
 * next letter is too, so "API keys" stays as it is. */
export function inSentence(reason: string): string {
  const r = reason.trim().replace(/\.$/, "");
  return /^[A-Z][a-z]/.test(r) ? r[0].toLowerCase() + r.slice(1) : r;
}

const inWords = new Intl.ListFormat("en", { type: "conjunction" });

type Values = Record<string, string | number>;
// Each kind's words, as literal keys so the key scan finds them.
const words: Record<Kind, { done: (v: Values) => string; failed: (v: Values) => string; running: (v: Values) => string }> = {
  trash: { done: (v) => t("bulk.trash.done", v), failed: (v) => t("bulk.trash.failed", v), running: (v) => t("bulk.trash.running", v) },
  restore: { done: (v) => t("bulk.restore.done", v), failed: (v) => t("bulk.restore.failed", v), running: (v) => t("bulk.restore.running", v) },
  publish: { done: (v) => t("bulk.publish.done", v), failed: (v) => t("bulk.publish.failed", v), running: (v) => t("bulk.publish.running", v) },
  unpublish: {
    done: (v) => t("bulk.unpublish.done", v),
    failed: (v) => t("bulk.unpublish.failed", v),
    running: (v) => t("bulk.unpublish.running", v),
  },
  move: { done: (v) => t("bulk.move.done", v), failed: (v) => t("bulk.move.failed", v), running: (v) => t("bulk.move.running", v) },
  // In users.json, which the users list loads before it shows a row.
  delete: {
    done: (v) => t("users.bulk.delete.done", v),
    failed: (v) => t("users.bulk.delete.failed", v),
    running: (v) => t("users.bulk.delete.running", v),
  },
  // In trash.json, which the Trash loads before it shows a row.
  purge: {
    done: (v) => t("trash.bulk.purge.done", v),
    failed: (v) => t("trash.bulk.purge.failed", v),
    running: (v) => t("trash.bulk.purge.running", v),
  },
};

/** "Moving 3 of 12 to the Trash…" while `kind` runs. */
export const running = (kind: Kind, done: number, count: number) => words[kind].running({ done, count });

/** The banner after a bulk action (D16): how many it changed, then each one it couldn't and
 * why. `label` is the collection's name as it reads in a sentence; `folder` the one moved to. */
export function summary(kind: Kind, out: Outcome, label: { one: string; other: string }, folder = ""): string {
  const count = out.done.length;
  const said = words[kind].done({ count, label: count === 1 ? label.one : label.other, folder });
  const failed = out.failed.length ? ` ${words[kind].failed({ count: out.failed.length, failures: inWords.format(out.failed.map(failure)) })}` : "";
  // P39: only a publish holds any, after a 423 loaded locks.json.
  const held = out.held?.length ? ` ${t("locks.notPublished", { count: out.held.length })}` : "";
  return said + failed + held;
}
