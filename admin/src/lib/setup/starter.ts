import { request } from "#lib/api/client.ts";
import { ApiError } from "#lib/api/errors.ts";
import { settled } from "#lib/api/jobs.ts";
import type { Schema, SchemaEntry } from "#lib/session.svelte.ts";
import blog from "./blog.json";

/** The Blog starter's schemas, in `tachyon schema export` format, each after what it links to. */
export const BLOG = blog.collections as Schema[];

/** An entry's progress; "stopped" is one never sent because an earlier one failed. */
export type StepState = "waiting" | "working" | "made" | "skipped" | "failed" | "stopped";
export type StarterResult = { made: string[]; skipped: string[]; error?: ApiError; failed?: string; aborted?: boolean };
type Options = { signal?: AbortSignal; pollMs?: number; polls?: number };
/** Makes each schema with `POST /api/admin/collections`, one at a time and in order. A 409
 * with code `taken` skips that entry and reports it; any other error stops there,
 * leaving what was made. A create the server queues counts once its job is done. `onStep`
 * hears each entry's progress; after `signal` aborts nothing more is sent or reported. */
export async function applyStarter(
  entries: Schema[],
  onStep?: (slug: string, state: StepState) => void,
  opts: Options = {},
): Promise<StarterResult> {
  const result: StarterResult = { made: [], skipped: [] };
  const { signal } = opts;
  for (const entry of entries) {
    if (signal?.aborted) return { ...result, aborted: true };
    onStep?.(entry.slug, "working");
    try {
      const answer = await request<{ job?: { id: string } } | undefined>("POST", "/api/admin/collections", { json: entry, signal });
      // A 202 carries the job; a 201 carries the schema.
      if (answer?.job) await settled(answer.job.id, opts);
    } catch (e) {
      if (signal?.aborted) return { ...result, aborted: true };
      if (e instanceof ApiError && e.status === 409 && e.code === "taken") {
        result.skipped.push(entry.slug);
        onStep?.(entry.slug, "skipped");
        continue;
      }
      onStep?.(entry.slug, "failed");
      const error = e instanceof ApiError ? e : new ApiError({ status: 0, title: String(e) });
      return { ...result, error, failed: entry.slug };
    }
    if (signal?.aborted) return { ...result, aborted: true };
    result.made.push(entry.slug);
    onStep?.(entry.slug, "made");
  }
  return result;
}

/** Whether the install has no collections or globals of its own: built-ins and shared blocks
 * don't count. */
export const ownsNothing = (schemas: SchemaEntry[]): boolean =>
  !schemas.some((e) => !e.builtin && (e.schema.kind ?? "collection") !== "block");
