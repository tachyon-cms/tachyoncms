-- The setup token: while no account exists, `POST /api/setup` needs it, so a fresh server on
-- a public address can't be claimed by whoever finds it first. At most one row, its SHA-256
-- only; setup deletes it in the transaction that makes the first Admin.
CREATE TABLE setup_tokens (
    id smallint PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    hash bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
