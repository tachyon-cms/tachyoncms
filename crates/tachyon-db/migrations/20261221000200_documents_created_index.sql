-- no-transaction
-- `documents_updated` for `createdAt`, which both copies share. The ID's order isn't a
-- stand-in: an ID can be given on create, so it needn't follow the time.
CREATE INDEX CONCURRENTLY IF NOT EXISTS documents_created
    ON documents (tenant_id, collection_id, created_at DESC, id DESC) WHERE deleted_at IS NULL;
