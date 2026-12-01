-- Preview tokens: short-lived credentials a signed-in user mints for one document, so the
-- site can show its draft. Each is bound to the session that minted it and ends with it.
CREATE TABLE preview_tokens (
    id            uuid PRIMARY KEY,
    tenant_id     uuid NOT NULL REFERENCES tenants (id),
    session_id    uuid NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    user_id       uuid NOT NULL,
    -- `read`: GETs of the document, with `draft` and `depth`, for 5 minutes; `populate`:
    -- live preview of it.
    scope         text NOT NULL CHECK (scope IN ('read', 'populate')),
    -- Globals are collections of kind global, and their document's ID is the collection's.
    collection_id uuid NOT NULL REFERENCES collections (id) ON DELETE CASCADE,
    document_id   uuid NOT NULL,
    -- Found by its prefix, as API keys are; the secret is only ever stored hashed.
    prefix        text NOT NULL UNIQUE,
    token_hash    bytea NOT NULL,
    expires_at    timestamptz NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now()
);

-- The session and collection cascades, revoking a user's tokens, and the sweep each find
-- theirs by index.
CREATE INDEX preview_tokens_session ON preview_tokens (session_id);
CREATE INDEX preview_tokens_user ON preview_tokens (user_id);
CREATE INDEX preview_tokens_expires ON preview_tokens (expires_at);
CREATE INDEX preview_tokens_collection ON preview_tokens (collection_id);
