-- SVGs on a bucket were stored inline, so a bucket's own URL opened one as a page; they're
-- stored as downloads now. The `file_attributes` walk goes over the live files again from
-- the first, passing over what's stored so already. A walk still pending from the last
-- time starts again from the first, so it can't miss the SVGs it had passed.
INSERT INTO jobs (id, tenant_id, kind, payload, run_at, state, dedupe_key, max_attempts)
SELECT gen_random_uuid(), '00000000-0000-0000-0000-000000000001', 'file_attributes',
       '{"after": null}', now(), 'queued', 'file_attributes', 20
WHERE EXISTS (SELECT 1 FROM files WHERE state = 'live')
ON CONFLICT (tenant_id, dedupe_key) WHERE state IN ('queued', 'running')
DO UPDATE SET payload = '{"after": null}';
