-- `transfers.rights`: for an export, a digest of everything that decided what its maker
-- could read when the file was made (their role, profile and key scopes, and every
-- collection's schema version and read rules for them). The file is served only while the
-- maker's rights, worked out again, give the same digest. NULL for imports.
ALTER TABLE transfers ADD COLUMN rights bytea NULL;
