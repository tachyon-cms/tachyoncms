-- A server before this one deleted a user and left their login in place, so the email
-- stayed taken and the password still checked. This wipes those logins the way a delete
-- does now (`wipe_login` in crates/tachyon-db/src/auth.rs). `tachyon serve` runs this
-- statement again at every start (`wipe_deleted_logins`), for an older server still
-- deleting beside a newer one; the last condition makes a second run change nothing. It
-- matches the tombstone exactly, since a real address may start with `deleted:`, and checks
-- the hash too, so a password that landed on a wiped login is wiped again.
UPDATE accounts a SET email = 'deleted:' || a.user_id, password_hash = '!deleted' FROM documents d WHERE d.id = a.user_id AND d.deleted_at IS NOT NULL AND (a.email <> 'deleted:' || a.user_id OR a.password_hash <> '!deleted');
