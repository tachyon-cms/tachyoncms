-- Which collection the system made for itself, told apart from one of the same slug its
-- owner made before the system needed the slug. Up to v0.2.0 anyone could make a `folders`
-- collection; the built-in one came with the files migration, and every `folders`
-- collection made since then was the system's, since a schema save has refused the slug.
ALTER TABLE collections ADD COLUMN builtin boolean NOT NULL DEFAULT false;

UPDATE collections SET builtin = true
WHERE slug = 'folders'
  AND created_at >= (SELECT installed_on FROM _sqlx_migrations WHERE version = 20261110000000);
