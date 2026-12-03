-- Fails fast rather than queue every write to `documents` behind a long transaction.
SET LOCAL lock_timeout = '30s';

-- Ids a create may never take again: every document row ever deleted, and every id still
-- named somewhere after its document went. Relationship values, `created_by`, owner rules
-- and share links can outlive the row they name; a new document with that id would
-- silently become what they point at. One row per deleted document, kept for good.
-- No tenant column: `documents.id` is one key across tenants, so a retired id is retired
-- everywhere.
CREATE TABLE retired_ids (
    id         uuid PRIMARY KEY,
    retired_at timestamptz NOT NULL DEFAULT now()
);

-- Every path that removes a row (purge, a user's delete, a collection's cascade) fires
-- this, so no route can forget. A soft delete keeps the row, and its id stays taken there.
CREATE FUNCTION retire_document_id() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO retired_ids (id) VALUES (OLD.id) ON CONFLICT DO NOTHING;
    RETURN NULL;
END
$$;

-- Before the seed, in this one transaction: `CREATE TRIGGER` takes a SHARE ROW EXCLUSIVE
-- lock on `documents`, so no delete can commit between the seed's snapshot and the
-- trigger's first row. The lock waits behind any open transaction that wrote `documents`
-- (every new write then queues behind it, until `lock_timeout` above fails the upgrade
-- and it can be run again), and is held until commit, through the seed's
-- scans of `documents` and `versions`, which have no index on these columns: writes to
-- `documents` wait for seconds on a large database. Reads don't. Hence the release note:
-- don't start the upgrade during a schema change.
CREATE TRIGGER documents_retire_id
    AFTER DELETE ON documents
    FOR EACH ROW EXECUTE FUNCTION retire_document_id();

-- The trigger only sees deletes from now on. Before it, every id these columns name whose
-- document is gone: none has a foreign key, so each may hold a purged user's or
-- document's id. An id held only inside JSON (a relationship value) from a delete before
-- now isn't found, and could be reused; scanning every JSON value for UUIDs isn't worth it.
INSERT INTO retired_ids (id)
SELECT r.id FROM (
    SELECT created_by FROM documents
    UNION SELECT updated_by FROM documents
    UNION SELECT created_by FROM versions
    -- Nil marks a client's failures on every account, not a user.
    UNION SELECT user_id FROM login_failures
          WHERE user_id <> '00000000-0000-0000-0000-000000000000'
    UNION SELECT user_id FROM preview_tokens
    UNION SELECT document_id FROM preview_tokens
    UNION SELECT issued_to FROM files
    UNION SELECT document_id FROM files
    UNION SELECT created_by FROM jobs
) AS r (id)
WHERE r.id IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM documents d WHERE d.id = r.id);
