-- The trigger (previous migration) only sees deletes from its commit on. This retires
-- every id the columns below name whose document was gone before then. It runs as its own
-- migration, so writes to `documents` don't wait through its scans of `documents` and
-- `versions`. Nothing is missed in between: `CREATE TRIGGER` waited out every open
-- deleter before it committed, so a delete is either gone before this snapshot (and found
-- here when a column names it) or fired the trigger. `serve` runs every pending migration
-- before it serves, so no create takes an id between the two. A delete the trigger caught
-- that this also finds is skipped by ON CONFLICT.
-- None of these columns has a foreign key, so each may hold a purged user's or document's
-- id. Any id held only inside JSON (a relationship value) from a delete before the trigger
-- isn't found, and could be reused; scanning every JSON value for UUIDs isn't worth it.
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
  AND NOT EXISTS (SELECT 1 FROM documents d WHERE d.id = r.id)
ON CONFLICT DO NOTHING;
