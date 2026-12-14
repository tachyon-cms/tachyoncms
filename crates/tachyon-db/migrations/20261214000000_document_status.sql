-- Where a document stands, as reads and `_status` give it: a draft with a publish queued
-- or running is `scheduled`. Worked out from the job rather than stored, so every way a
-- job ends (it runs, is cancelled or replaced, fails, or the document goes to the trash)
-- ends it here too, on any server. A live document with a publish queued stays
-- `published`. SQL and STABLE, so the planner inlines it.
CREATE FUNCTION document_status(doc uuid, status text) RETURNS text
    LANGUAGE sql STABLE AS $$
    SELECT CASE
        WHEN status = 'draft' AND EXISTS (
            SELECT 1 FROM jobs
            WHERE jobs.document_id = doc AND jobs.kind = 'publish'
              AND jobs.state IN ('queued', 'running')
        ) THEN 'scheduled'
        ELSE status
    END
$$;
