-- Fails fast rather than queue every request touching `files` behind a long transaction.
SET LOCAL lock_timeout = '30s';

-- Two hashes on every stored file, so a client can find an upload by its bytes:
-- `sha256` of the bytes as sent, `stored_sha256` of the bytes as stored after any rewrite.
-- Files stored before this have neither; one walk over the live files hashes them (the
-- `hash_files` job), and a file it has to pass over is marked `hash_skipped_at`. A database
-- with no files yet has none to walk.
ALTER TABLE files
    ADD COLUMN sha256 text,
    ADD COLUMN stored_sha256 text,
    ADD COLUMN hash_skipped_at timestamptz;

INSERT INTO jobs (id, tenant_id, kind, payload, run_at, state, dedupe_key, max_attempts)
SELECT gen_random_uuid(), '00000000-0000-0000-0000-000000000001', 'hash_files',
       '{"after": null}', now(), 'queued', 'hash_files', 20
WHERE EXISTS (SELECT 1 FROM files WHERE state = 'live');
