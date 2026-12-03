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

-- `CREATE TRIGGER` takes a SHARE ROW EXCLUSIVE lock on `documents` for the rest of this
-- short transaction. It waits behind any open transaction that wrote `documents`, so once
-- it holds the lock no delete is left uncommitted that the trigger can't see; every new
-- write queues behind it meanwhile, until `lock_timeout` above fails the upgrade and it can
-- be run again. Hence the release note: don't start the upgrade during a schema change.
-- The seed of ids already gone runs in the next migration, without this lock.
CREATE TRIGGER documents_retire_id
    AFTER DELETE ON documents
    FOR EACH ROW EXECUTE FUNCTION retire_document_id();
