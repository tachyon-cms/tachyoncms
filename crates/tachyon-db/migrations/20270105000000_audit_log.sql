-- What a host command or a job changed, kept where a later task can say who did it and when.
-- A new table and a nullable column: nothing an older server running beside this one reads.
CREATE TABLE audit_log (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL REFERENCES tenants (id),
    at timestamptz NOT NULL DEFAULT now(),
    actor_type text NOT NULL CHECK (actor_type IN ('host', 'user', 'key', 'system')),
    actor_id uuid,
    action text NOT NULL,
    subject_type text,
    subject_id uuid,
    client inet,
    detail jsonb NOT NULL DEFAULT '{}'
);

CREATE INDEX audit_log_at ON audit_log (tenant_id, at DESC);

ALTER TABLE jobs ADD COLUMN error_code text;
