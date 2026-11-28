-- Files of active types stored on a bucket before they were stored as downloads are still
-- served inline from the bucket's own URL. One walk over the live files stores them again
-- (the `file_attributes` job); a database with no files yet has none to walk.
INSERT INTO jobs (id, tenant_id, kind, payload, run_at, state, dedupe_key, max_attempts)
SELECT gen_random_uuid(), '00000000-0000-0000-0000-000000000001', 'file_attributes',
       '{"after": null}', now(), 'queued', 'file_attributes', 2147483647
WHERE EXISTS (SELECT 1 FROM files WHERE state = 'live');
