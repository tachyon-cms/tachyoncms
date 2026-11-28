-- The hourly sweep deletes sessions past their end or idle too long. Without these it
-- reads every session to find them; with both, Postgres finds either kind by index.
CREATE INDEX sessions_expires ON sessions (expires_at);
CREATE INDEX sessions_last_seen ON sessions (last_seen_at);
