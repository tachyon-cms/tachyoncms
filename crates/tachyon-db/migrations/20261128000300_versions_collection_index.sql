-- A schema change counts and rewrites a collection's versions. Without this it reads every
-- version to find them; with it, Postgres reads only that collection's, in ID order.
CREATE INDEX versions_collection ON versions (tenant_id, collection_id, id);
