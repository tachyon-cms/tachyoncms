-- Share links: `share` preview tokens a publisher mints for someone with no account. They
-- outlive any session, so they keep none, and may be minted through an API key.

-- A share link belongs to no session.
ALTER TABLE preview_tokens ALTER COLUMN session_id DROP NOT NULL;
-- `share`: GETs of the document as a draft, for as long as its minter chose.
ALTER TABLE preview_tokens DROP CONSTRAINT preview_tokens_scope_check;
ALTER TABLE preview_tokens ADD CONSTRAINT preview_tokens_scope_check
    CHECK (scope IN ('read', 'populate', 'share'));
-- Exactly the share links have no session, so the other scopes still end with theirs.
ALTER TABLE preview_tokens ADD CONSTRAINT preview_tokens_share_sessionless
    CHECK ((scope = 'share') = (session_id IS NULL));
-- The key a link was minted through, whose revoke or expiry ends the link.
ALTER TABLE preview_tokens ADD COLUMN api_key_id uuid NULL
    REFERENCES api_keys (id) ON DELETE CASCADE;
-- What the minter wrote to tell their links apart.
ALTER TABLE preview_tokens ADD COLUMN note text NULL CHECK (char_length(note) <= 200);
-- The collection cascade, a document's revokes and its list of links find theirs by this.
DROP INDEX preview_tokens_collection;
CREATE INDEX preview_tokens_document ON preview_tokens (collection_id, document_id);
-- Key revoke and rotate delete a key's links by this.
CREATE INDEX preview_tokens_api_key ON preview_tokens (api_key_id) WHERE api_key_id IS NOT NULL;
