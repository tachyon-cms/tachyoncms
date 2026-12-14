-- A draft with a publish queued or running reads as `scheduled` (`status_expr` in
-- crates/tachyon-db/src/query.rs). It's worked out from the job rather than stored, so
-- every way a job ends ends it too, on any server. Reads ask for the pending publishes
-- once per query, hashed; this keeps that set small to find.
CREATE INDEX jobs_pending_publish ON jobs (document_id)
    WHERE kind = 'publish' AND state IN ('queued', 'running');

-- Nothing stores `scheduled`; a row that did would read so for ever. It goes back to
-- what its copies say. The check still allows the value.
UPDATE documents
SET status = CASE WHEN published IS NULL THEN 'draft' ELSE 'published' END
WHERE status = 'scheduled';
