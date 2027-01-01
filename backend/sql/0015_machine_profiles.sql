-- Operator-maintained inventory is independent of Hub snapshots and command revisions.
ALTER TABLE machine_hubs
    ADD COLUMN profile_json JSONB NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(profile_json) = 'object'),
    ADD COLUMN profile_revision INTEGER NOT NULL DEFAULT 0 CHECK (profile_revision >= 0);
UPDATE alembic_version SET version_num='0015_machine_profiles' WHERE version_num='0014_machine_names';
