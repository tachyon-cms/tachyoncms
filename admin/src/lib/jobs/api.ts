import { request } from "#lib/api/client.ts";
import type { JobState } from "#lib/api/jobs.ts";

export type { JobState };
/** A kept refusal as the viewer may see it (spec S8): field errors on fields they can't read
 * are left out, and `hiddenErrors` says some were without saying how many. */
export type JobProblem = { type?: string; title?: string; status?: number; code?: string; errors?: { path: string; message: string }[]; hiddenErrors?: true };
/** One row of `GET /api/admin/jobs` (spec S9). */
export type Job = {
  id: string;
  kind: string;
  state: JobState;
  attempts: number;
  maxAttempts: number;
  runAt: string;
  createdAt: string;
  finishedAt: string | null;
  document: { collection: string; id: string; title: string | null } | null;
  createdBy: { id: string; email: string } | null;
  error: { code: string; problem?: JobProblem } | null;
  canRetry: boolean;
  canCancel: boolean;
};
export type JobQuery = { state?: JobState; kind?: string; since?: string; after?: string; page?: number; limit?: number };
export type JobPage = { docs: Job[]; totalDocs: number; page: number; limit: number; hasNextPage: boolean };

const path = (q: JobQuery) => {
  const qs = new URLSearchParams(Object.entries(q).flatMap(([k, v]) => (v === undefined ? [] : [[k, String(v)]]))).toString();
  return qs ? `/api/admin/jobs?${qs}` : "/api/admin/jobs";
};

/** A page of jobs, newest first (failed ones by when they failed). */
export const listJobs = (q: JobQuery, signal?: AbortSignal): Promise<JobPage> => request<JobPage>("GET", path(q), { signal });

/** How many jobs `q` matches, without reading them. */
export const countJobs = async (q: Omit<JobQuery, "page" | "limit">, signal?: AbortSignal): Promise<number> =>
  (await request<{ totalDocs: number }>("GET", path({ ...q, limit: 0 }), { signal })).totalDocs;

/** Queues a failed job again; the answer is its row now. A 409 `changed_since` means what it
 * works on moved on since it failed. */
export const retryJob = (id: string): Promise<Job> => request<Job>("POST", `/api/admin/jobs/${encodeURIComponent(id)}/retry`);

/** Cancels a queued job; the answer is its row now. */
export const cancelJob = (id: string): Promise<Job> => request<Job>("POST", `/api/admin/jobs/${encodeURIComponent(id)}/cancel`);
