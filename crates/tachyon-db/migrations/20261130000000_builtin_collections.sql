-- Which collection the system made for itself, told apart from one of the same slug its
-- owner made before the system needed the slug. Up to v0.2.0 anyone could make a `folders`
-- collection; the built-in one came with the files migration, and every `folders`
-- collection made since then was the system's, since a schema save has refused the slug.
-- Up to a minute before it counts too, when it has the system's `collections` select and
-- `folder` relationship: so a clock stepped back between that migration and the server
-- making the folders doesn't leave them unmarked, while an owner's own made just before
-- the upgrade, without that shape, stays theirs.
ALTER TABLE collections ADD COLUMN builtin boolean NOT NULL DEFAULT false;

UPDATE collections c SET builtin = true
FROM _sqlx_migrations m
WHERE m.version = 20261110000000
  AND c.slug = 'folders'
  AND (c.created_at >= m.installed_on
       OR (c.created_at >= m.installed_on - interval '1 minute'
           AND c.schema -> 'fields' @> '[{"name": "collections", "type": "select"}]'
           AND c.schema -> 'fields'
               @> '[{"name": "folder", "type": "relationship", "relationTo": "folders"}]'));
