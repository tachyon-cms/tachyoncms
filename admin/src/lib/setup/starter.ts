import { request } from "#lib/api/client.ts";
import { ApiError } from "#lib/api/errors.ts";
import type { Schema, SchemaEntry } from "#lib/session.svelte.ts";
import blog from "./blog.json";

/** The Blog starter's schemas, in `tachyon schema export` format, each after what it links to. */
export const BLOG = blog.collections as Schema[];

/** An entry's progress; "stopped" is one never sent because an earlier one failed. */
export type StepState = "waiting" | "working" | "made" | "skipped" | "failed" | "stopped";
export type StarterResult = { made: string[]; skipped: string[]; error?: ApiError; failed?: string };

/** Makes each schema with `POST /api/admin/collections`, one at a time and in order. A 409 means
 * the slug is taken, so that entry is skipped and reported; any other error stops there,
 * leaving what was made. `onStep` hears each entry's progress. */
export async function applyStarter(entries: Schema[], onStep?: (slug: string, state: StepState) => void): Promise<StarterResult> {
  const result: StarterResult = { made: [], skipped: [] };
  for (const entry of entries) {
    onStep?.(entry.slug, "working");
    try {
      // shortcut: a 202 (the create queued as a job) counts as made; a fresh install has no
      // rows to scan, so it never queues. Wait on the job if starters reach older installs.
      await request("POST", "/api/admin/collections", { json: entry });
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        result.skipped.push(entry.slug);
        onStep?.(entry.slug, "skipped");
        continue;
      }
      onStep?.(entry.slug, "failed");
      const error = e instanceof ApiError ? e : new ApiError({ status: 0, title: String(e) });
      return { ...result, error, failed: entry.slug };
    }
    result.made.push(entry.slug);
    onStep?.(entry.slug, "made");
  }
  return result;
}

/** Whether the install has no collections or globals of its own: built-ins and shared blocks
 * don't count. */
export const ownsNothing = (schemas: SchemaEntry[]): boolean =>
  !schemas.some((e) => !e.builtin && (e.schema.kind ?? "collection") !== "block");
