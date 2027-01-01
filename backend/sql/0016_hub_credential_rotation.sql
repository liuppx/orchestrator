-- A pending token only proves possession to the confirmation endpoint.
ALTER TABLE machine_hub_credentials
    ADD COLUMN pending_digest VARCHAR(64) UNIQUE,
    ADD COLUMN pending_until TIMESTAMPTZ,
    ADD COLUMN rotated_at TIMESTAMPTZ,
    ADD CONSTRAINT complete_pending_rotation CHECK ((pending_digest IS NULL) = (pending_until IS NULL));
UPDATE alembic_version SET version_num='0016_hub_credential_rotation' WHERE version_num='0015_machine_profiles';
