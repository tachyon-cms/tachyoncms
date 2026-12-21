-- no-transaction
-- The admin lists a collection newest-edited first, reading drafts where they're on
-- (`-updatedAt`): without this, page 1 sorts every document in the collection. One index
-- serves both ways: descending it's the order itself; ascending (`updated_at ASC, id DESC`)
-- Postgres walks it backwards and sorts only within each run of equal times.
--
-- CONCURRENTLY, so writes go on while it builds; that needs a migration of its own,
-- outside a transaction. A build cut short leaves the index invalid, which IF NOT EXISTS
-- would then skip: `indexes::repair_migrated` rebuilds it at the next start.
CREATE INDEX CONCURRENTLY IF NOT EXISTS documents_updated
    ON documents (tenant_id, collection_id, updated_at DESC, id DESC) WHERE deleted_at IS NULL;
