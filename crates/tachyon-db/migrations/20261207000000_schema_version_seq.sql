-- A schema deleted and made again under its slug mustn't take up a version its old row
-- held, or a client holding that version could save over the new one as if nothing had
-- changed. `schema_version_seq` is a high-water mark: every delete raises it to the
-- deleted row's version, and every new row starts above it. Fresh databases start at 1 as
-- before; saves still add 1, which clients rely on to tell their own save from another.
-- `setval` isn't undone by a rollback, so a delete that rolls back leaves the mark high,
-- which only makes the next new row start higher.
CREATE SEQUENCE schema_version_seq MINVALUE 0 START 0;

-- Rows deleted before this migration are gone, so the mark starts at the highest version
-- still stored: any slug made again from now on starts above every version it shows.
SELECT setval('schema_version_seq', coalesce(max(schema_version), 0)) FROM collections;

CREATE FUNCTION collections_version_mark() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- Read-then-set is only safe with one writer at a time: R42's lock, which schema saves
    -- already hold (re-entrant), is taken here too so no caller can skip it.
    PERFORM pg_advisory_xact_lock(7311002);
    PERFORM setval('schema_version_seq',
                   greatest((SELECT last_value FROM schema_version_seq), OLD.schema_version));
    RETURN OLD;
END
$$;

CREATE TRIGGER collections_version_mark AFTER DELETE ON collections
    FOR EACH ROW EXECUTE FUNCTION collections_version_mark();

CREATE FUNCTION collections_version_start() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- As above: the mark mustn't move between this read and the insert's commit.
    PERFORM pg_advisory_xact_lock(7311002);
    NEW.schema_version := greatest(NEW.schema_version,
                                   (SELECT last_value FROM schema_version_seq) + 1);
    RETURN NEW;
END
$$;

CREATE TRIGGER collections_version_start BEFORE INSERT ON collections
    FOR EACH ROW EXECUTE FUNCTION collections_version_start();
