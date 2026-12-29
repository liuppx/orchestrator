ALTER TABLE machine_hub_commands ADD COLUMN payload_json JSON;

ALTER TABLE agent_instances ALTER COLUMN port DROP NOT NULL;

UPDATE alembic_version SET version_num='0008_hub_runtime_create' WHERE alembic_version.version_num = '0007_machine_hub_protocol';
