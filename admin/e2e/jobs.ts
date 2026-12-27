// Jobs for the Tools › Jobs e2e, written straight into an install's database (plan P8): the
// shipped build has no handle that makes a failed job, and a real one would need a server
// killed mid-run.
import { execFileSync } from "node:child_process";

/** Inserts a failed job and returns its id. `createdBy` is an account's email; left out, the
 * job has no creator, as the server's own jobs don't. `finishedAgo` is a Postgres interval
 * ("2 hours"). With `documentId`, the job is about that document, in its collection. */
export function seedFailedJob(
  db: string,
  opts: { kind: string; documentId?: string; errorCode: string; attempts: number; maxAttempts: number; finishedAgo: string; createdBy?: string },
): string {
  // psql fills :'name' as a quoted literal, so no value is pasted into the SQL. gen_random_uuid,
  // not uuidv7: the server supports Postgres 16, and uuidv7() is built in only from 18.
  const vars = { kind: opts.kind, doc: opts.documentId ?? "", code: opts.errorCode, attempts: opts.attempts, max: opts.maxAttempts, ago: opts.finishedAgo, email: opts.createdBy ?? "" };
  const sql = `
    INSERT INTO jobs (id, tenant_id, kind, document_id, collection_id, run_at, state, attempts, max_attempts,
                      last_error, error_code, created_by, created_at, finished_at)
    SELECT gen_random_uuid(), '00000000-0000-0000-0000-000000000001', :'kind', d.id, d.collection_id,
           now() - :'ago'::interval, 'failed', :'attempts'::int, :'max'::int,
           'seeded by the e2e', :'code',
           (SELECT user_id FROM accounts WHERE email = NULLIF(:'email', '')),
           now() - :'ago'::interval - interval '1 minute', now() - :'ago'::interval
    FROM (SELECT NULLIF(:'doc', '')::uuid AS wanted) w
    LEFT JOIN documents d ON d.id = w.wanted
    RETURNING id;`;
  const args = Object.entries(vars).flatMap(([k, v]) => ["-v", `${k}=${v}`]);
  return execFileSync("psql", [db, "-q", "-t", "-A", "-v", "ON_ERROR_STOP=1", ...args], { input: sql, encoding: "utf8" }).trim();
}

/** Inserts a queued job, due `dueIn` from now (a Postgres interval, "1 day"), so no worker
 * claims it first, and returns its id. */
export function seedQueuedJob(db: string, opts: { kind: string; dueIn: string; createdBy?: string }): string {
  const vars = { kind: opts.kind, due: opts.dueIn, email: opts.createdBy ?? "" };
  const sql = `
    INSERT INTO jobs (id, tenant_id, kind, run_at, state, attempts, max_attempts, created_by, created_at)
    SELECT gen_random_uuid(), '00000000-0000-0000-0000-000000000001', :'kind', now() + :'due'::interval, 'queued', 0, 5,
           (SELECT user_id FROM accounts WHERE email = NULLIF(:'email', '')), now()
    RETURNING id;`;
  const args = Object.entries(vars).flatMap(([k, v]) => ["-v", `${k}=${v}`]);
  return execFileSync("psql", [db, "-q", "-t", "-A", "-v", "ON_ERROR_STOP=1", ...args], { input: sql, encoding: "utf8" }).trim();
}
