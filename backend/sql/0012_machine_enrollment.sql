-- Pending codes reserve a name without creating a routable Hub.
CREATE TABLE machine_hub_enrollments (
    hub_id VARCHAR(128) PRIMARY KEY,
    enrollment_id VARCHAR(36) NOT NULL UNIQUE,
    issued_by VARCHAR(42) NOT NULL,
    code_digest VARCHAR(64) UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    revoked_at TIMESTAMPTZ,
    claimed_at TIMESTAMPTZ,
    registered_hub VARCHAR(128) REFERENCES machine_hubs(id) ON DELETE CASCADE,
    CHECK (registered_hub IS NULL OR registered_hub = hub_id),
    CHECK ((claimed_at IS NULL) = (registered_hub IS NULL)),
    CHECK (claimed_at IS NULL OR revoked_at IS NULL),
    CHECK ((code_digest IS NOT NULL) = (revoked_at IS NULL AND claimed_at IS NULL))
);
CREATE INDEX ix_machine_enrollment_issuer ON machine_hub_enrollments (issued_by, expires_at);
UPDATE alembic_version SET version_num='0012_machine_enrollment' WHERE version_num='0011_machine_observations';
