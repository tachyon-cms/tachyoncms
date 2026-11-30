-- Wrong passwords were counted per account, so anyone who knew an email could keep its
-- owner locked out. They're counted here instead, in three kinds of row: an account from
-- one client (user_id and client), an account from everywhere (client ''), and a client
-- on every account (user_id nil). A client is an IPv4 address or an IPv6 /64.
CREATE TABLE login_failures (
    user_id          uuid NOT NULL,
    client           text NOT NULL,
    failures         integer NOT NULL DEFAULT 0,
    first_failure_at timestamptz NOT NULL DEFAULT now(),
    locked_until     timestamptz,
    PRIMARY KEY (user_id, client)
);

-- For the hourly sweep, which deletes rows whose window and lock have both passed.
CREATE INDEX login_failures_first_failure ON login_failures (first_failure_at);

ALTER TABLE accounts
    DROP COLUMN failed_logins,
    DROP COLUMN first_failure_at,
    DROP COLUMN locked_until;
