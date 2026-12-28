ALTER TABLE identity_login_sessions ADD COLUMN username VARCHAR(255);

UPDATE alembic_version SET version_num='0009_identity_session_username' WHERE alembic_version.version_num = '0008_hub_runtime_create';
