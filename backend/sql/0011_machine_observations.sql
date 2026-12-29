-- The first inventory after upgrade establishes its receipt time.
ALTER TABLE machine_hubs ADD COLUMN inventory_received_at TIMESTAMPTZ;
ALTER TABLE machine_hub_commands ADD COLUMN target_revision VARCHAR(64);

CREATE TABLE machine_resource_samples (
    hub_id VARCHAR(128) NOT NULL REFERENCES machine_hubs(id) ON DELETE CASCADE,
    minute TIMESTAMPTZ NOT NULL,
    sampled_at TIMESTAMPTZ NOT NULL,
    cpu_percent REAL,
    memory_percent REAL,
    disk_percent REAL,
    PRIMARY KEY (hub_id, minute)
);

UPDATE alembic_version SET version_num='0011_machine_observations' WHERE version_num='0010_instance_deployment_mode';
