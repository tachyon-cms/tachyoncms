-- no-transaction
-- `documents_updated` for the published copy, whose time is `published_updated_at`.
CREATE INDEX CONCURRENTLY IF NOT EXISTS documents_published_updated
    ON documents (tenant_id, collection_id, published_updated_at DESC, id DESC)
    WHERE deleted_at IS NULL;
