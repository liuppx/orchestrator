CREATE TABLE installed_agents_new (
    owner_id VARCHAR(255) NOT NULL,
    app_id VARCHAR(255) NOT NULL,
    agent_id VARCHAR(255) NOT NULL,
    version VARCHAR(255) NOT NULL,
    status VARCHAR(32) NOT NULL,
    runtime VARCHAR(64) NOT NULL,
    task_id VARCHAR(255),
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
    CONSTRAINT pk_installed_agents PRIMARY KEY (owner_id, app_id)
);

INSERT INTO installed_agents_new (owner_id, app_id, agent_id, version, status, runtime, task_id, updated_at) SELECT 'project', app_id, agent_id, version, status, runtime, task_id, updated_at FROM installed_agents;

DROP TABLE installed_agents;

ALTER TABLE installed_agents_new RENAME TO installed_agents;

ALTER TABLE outbox_events ADD COLUMN lease_owner VARCHAR(255);

ALTER TABLE outbox_events ADD COLUMN lease_expires_at TIMESTAMP WITH TIME ZONE;

ALTER TABLE outbox_events ADD COLUMN last_error TEXT;

ALTER TABLE outbox_events ADD COLUMN remote_etag VARCHAR(255);

UPDATE alembic_version SET version_num='0002_task_leases' WHERE alembic_version.version_num = '0001_initial';
