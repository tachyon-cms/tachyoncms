import { request } from "#lib/api/client.ts";
import { ApiError, problemError } from "#lib/api/errors.ts";
import { t } from "#lib/i18n/t.ts";

export type JobState = "queued" | "running" | "done" | "failed" | "cancelled";
/** `GET /api/admin/jobs/{id}`. A failed job's `result` is `{ status, problem }`. */
export type JobStatus = { id: string; kind: string; state: JobState; attempts: number; runAt: string; finishedAt: string | null; result: unknown };
type Failure = { status?: number; problem?: Record<string, unknown> } | null;

/** The error a failed or cancelled job ends with: its problem, titled `untitled` when it has
 * no title (the status's own words if that's unset too), or `fallback` when it has no result. */
const failure = (job: JobStatus, fallback: string, untitled?: string) => {
  const r = job.result as Failure;
  return r?.problem
    ? problemError(r.status ?? 500, { ...r.problem, title: r.problem.title ?? untitled })
    : problemError(r?.status ?? 500, { title: fallback });
};

/** Waits for a queued create for up to `polls` checks. Throws the job's problem if it failed,
 * or says it's still going if the wait runs out. Returns quietly once `signal` aborts. */
export async function settled(id: string, { signal, pollMs = 1000, polls = 60 }: { signal?: AbortSignal; pollMs?: number; polls?: number } = {}): Promise<void> {
  for (let i = 0; i < polls; i++) {
    await new Promise((r) => setTimeout(r, pollMs));
    if (signal?.aborted) return;
    const job = await request<JobStatus>("GET", `/api/admin/jobs/${id}`, { signal });
    if (job.state === "done") return;
    if (job.state === "failed" || job.state === "cancelled") throw failure(job, t("starter.jobFailed"), t("starter.jobFailed"));
  }
  throw new ApiError({ status: 0, title: t("starter.jobFailed"), detail: t("starter.stillRunning", { id }) });
}

/** Resolves after `ms`, or rejects with the abort as soon as `signal` aborts. */
const wait = (ms: number, signal?: AbortSignal) =>
  new Promise<void>((resolve, reject) => {
    if (signal?.aborted) return reject(signal.reason);
    const stop = () => {
      clearTimeout(timer);
      reject(signal?.reason);
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", stop);
      resolve();
    }, ms);
    signal?.addEventListener("abort", stop, { once: true });
  });

/** Follows a queued schema change until it ends: every second for the first ten checks, then
 * every three, with no cap. Resolves with the job's `result`; throws its problem if it failed
 * or was cancelled; a poll with no answer is tried again. `onState` hears each new state once,
 * with the job. After `signal` aborts nothing more is sent and the promise rejects with the abort. */
export async function follow<T>(id: string, { signal, onState }: { signal?: AbortSignal; onState?: (s: JobState, job: JobStatus) => void } = {}): Promise<T> {
  let last: JobState | undefined;
  for (let i = 0; ; i++) {
    await wait(i < 10 ? 1000 : 3000, signal);
    let job: JobStatus;
    try {
      job = await request<JobStatus>("GET", `/api/admin/jobs/${id}`, { signal });
    } catch (e) {
      // The job runs on the server: a poll with no answer says nothing about it, so ask again.
      if (e instanceof ApiError && e.status === 0) continue;
      // Gone from the jobs list: it can't be followed, which isn't a missing page.
      if (e instanceof ApiError && e.status === 404) throw problemError(500, { title: t("jobs.cancelled") });
      throw e;
    }
    if (job.state !== last) onState?.((last = job.state), job);
    if (job.state === "done") return job.result as T;
    if (job.state === "failed" || job.state === "cancelled") throw failure(job, t("jobs.cancelled"));
  }
}
