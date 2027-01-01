-- The record of an import or export (`transfers`), its ledger (`transfer_rows`: one row per
-- source item per phase and pass) and the media files staged for it (`transfer_media`). No
-- keys to `collections`, `tenants` or `documents`, as `doc_locks` has none: a key would make
-- a schema change, or a document write, wait on the transfer rows that name it. A transfer
-- whose collection went reads as one whose collection is gone (crates/tachyon-db/src/
-- transfers.rs). The ledger and the media rows go with their transfer.
CREATE TABLE transfers (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('import', 'export')),
    format text NOT NULL CHECK (format IN ('csv', 'json', 'ndjson', 'wxr')),
    collection_id uuid NULL,
    state text NOT NULL CHECK (state IN ('uploaded', 'dry_running', 'reviewed', 'running',
                                         'paused', 'done', 'failed', 'cancelled')),
    options jsonb NULL,
    plan jsonb NULL,
    attempt int NOT NULL DEFAULT 0,
    storage text NOT NULL,
    key text NOT NULL,
    filename text NOT NULL,
    size bigint NOT NULL,
    sha256 bytea NOT NULL,
    counts jsonb NOT NULL DEFAULT '{}',
    progress jsonb NOT NULL DEFAULT '{}',
    job_id uuid NULL,
    created_by uuid NOT NULL,
    key_id uuid NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    started_at timestamptz NULL,
    finished_at timestamptz NULL,
    expires_at timestamptz NULL
);
CREATE INDEX transfers_expires ON transfers (expires_at) WHERE expires_at IS NOT NULL;
CREATE INDEX transfers_created_by ON transfers (tenant_id, created_by, created_at DESC);

CREATE TABLE transfer_rows (
    transfer_id uuid NOT NULL REFERENCES transfers (id) ON DELETE CASCADE,
    pass text NOT NULL CHECK (pass IN ('dry', 'real')),
    phase text NOT NULL,
    seq int NOT NULL,
    line int NULL,
    source_key text NULL,
    outcome text NOT NULL CHECK (outcome IN ('created', 'updated', 'unchanged', 'kept', 'skipped',
                                             'failed', 'would_create', 'would_update')),
    collection_id uuid NULL,
    document_id uuid NULL,
    notes jsonb NULL,
    PRIMARY KEY (transfer_id, pass, phase, seq)
);
-- Ledger rows in source order, as the rows route and the report page through them.
CREATE INDEX transfer_rows_order ON transfer_rows (transfer_id, pass, seq, phase);

CREATE TABLE transfer_media (
    transfer_id uuid NOT NULL REFERENCES transfers (id) ON DELETE CASCADE,
    wp_id bigint NOT NULL,
    path text NOT NULL,
    storage text NOT NULL,
    key text NOT NULL,
    sha256 bytea NOT NULL,
    size bigint NOT NULL,
    PRIMARY KEY (transfer_id, wp_id)
);
