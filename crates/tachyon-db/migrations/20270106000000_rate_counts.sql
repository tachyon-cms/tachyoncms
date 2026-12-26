-- Hits per rule and client in fixed windows, kept where every server can see them, so a
-- limit holds however many servers share the database. Unlogged: a crash forgets the
-- counts, which costs a minute of limits, and each hit skips the WAL.
CREATE UNLOGGED TABLE rate_counts (
    rule         text NOT NULL,
    client       text NOT NULL,
    window_start timestamptz NOT NULL,
    hits         int NOT NULL,
    PRIMARY KEY (rule, client, window_start)
);
