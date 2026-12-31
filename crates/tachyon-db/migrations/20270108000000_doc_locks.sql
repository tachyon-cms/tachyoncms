-- Who is editing a document or a global: one row per document or global, a lapsed row
-- replaced by the next take (`put` in crates/tachyon-db/src/locks.rs). No foreign keys at
-- all: one to `documents` would take `FOR KEY SHARE` on the document at every take, which
-- waits on a write's `FOR UPDATE`, and one to `collections` would wait out a schema change
-- that holds its row for its whole write, so lock routes touch only this table. Nor is
-- `tenant_id` a key to `tenants`, so the table holds no keys at all. Trashing or purging a
-- document deletes its row; a deleted user's row lapses. A global's row keeps its slug in
-- both `collection` and `global`.
CREATE TABLE doc_locks (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    collection text NOT NULL,
    doc_id uuid NULL,
    global text NULL,
    user_id uuid NOT NULL,
    token_hash bytea NOT NULL,
    taken_at timestamptz NOT NULL,
    renewed_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    taken_from_token_hash bytea NULL,
    CHECK ((doc_id IS NULL) <> (global IS NULL))
);
CREATE UNIQUE INDEX doc_locks_document ON doc_locks (tenant_id, collection, doc_id) WHERE doc_id IS NOT NULL;
CREATE UNIQUE INDEX doc_locks_global ON doc_locks (tenant_id, global) WHERE global IS NOT NULL;
