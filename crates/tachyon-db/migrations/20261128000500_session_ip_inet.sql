-- A session's address was text, compared as an address by casting it, which fails on any
-- value that isn't one. As inet it's always an address; text that isn't one is dropped.
CREATE FUNCTION pg_temp.as_inet(t text) RETURNS inet LANGUAGE plpgsql AS $$
BEGIN
    RETURN t::inet;
EXCEPTION WHEN others THEN
    RETURN NULL;
END
$$;

ALTER TABLE sessions ALTER COLUMN ip TYPE inet USING pg_temp.as_inet(ip);
