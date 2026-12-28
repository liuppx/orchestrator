ALTER TABLE agent_instances ADD COLUMN deployment_mode VARCHAR(16) DEFAULT 'service' NOT NULL;

ALTER TABLE agent_instances ADD COLUMN schedule_json JSON;

CREATE TABLE scheduled_runs (
    id VARCHAR(36) NOT NULL,
    instance_id VARCHAR(255) NOT NULL,
    owner_id VARCHAR(255) NOT NULL,
    trigger VARCHAR(16) DEFAULT 'schedule' NOT NULL,
    scheduled_for TIMESTAMP WITH TIME ZONE NOT NULL,
    started_at TIMESTAMP WITH TIME ZONE,
    finished_at TIMESTAMP WITH TIME ZONE,
    state VARCHAR(32) DEFAULT 'queued' NOT NULL,
    exit_code INTEGER,
    log_ref VARCHAR(1024),
    command_id VARCHAR(36),
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id),
    CONSTRAINT uq_scheduled_runs_instance_slot UNIQUE (instance_id, scheduled_for),
    FOREIGN KEY(instance_id) REFERENCES agent_instances (id) ON DELETE CASCADE
);

CREATE INDEX ix_scheduled_runs_instance_id ON scheduled_runs (instance_id);

CREATE INDEX ix_scheduled_runs_owner_id ON scheduled_runs (owner_id);

CREATE INDEX ix_scheduled_runs_instance_state ON scheduled_runs (instance_id, state);

UPDATE alembic_version SET version_num='0010_instance_deployment_mode' WHERE alembic_version.version_num = '0009_identity_session_username';
