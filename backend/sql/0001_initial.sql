CREATE TABLE alembic_version (
    version_num VARCHAR(32) NOT NULL,
    CONSTRAINT alembic_version_pkc PRIMARY KEY (version_num)
);


CREATE TABLE audit_events (
    id VARCHAR(255) NOT NULL,
    actor VARCHAR(255) NOT NULL,
    action VARCHAR(128) NOT NULL,
    resource VARCHAR(512) NOT NULL,
    outcome VARCHAR(64) NOT NULL,
    request_id VARCHAR(255),
    metadata_json JSONB NOT NULL,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id)
);

CREATE INDEX ix_audit_events_created_at ON audit_events (created_at);

CREATE TABLE consumed_challenges (
    digest VARCHAR(64) NOT NULL,
    expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
    consumed_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (digest)
);

CREATE INDEX ix_consumed_challenges_expires_at ON consumed_challenges (expires_at);

CREATE TABLE hook_events (
    id VARCHAR(255) NOT NULL,
    action VARCHAR(128) NOT NULL,
    instance_id VARCHAR(255) NOT NULL,
    payload JSONB NOT NULL,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id)
);

CREATE INDEX ix_hook_events_instance_id ON hook_events (instance_id);

CREATE TABLE installed_agents (
    app_id VARCHAR(255) NOT NULL,
    agent_id VARCHAR(255) NOT NULL,
    version VARCHAR(255) NOT NULL,
    status VARCHAR(32) NOT NULL,
    runtime VARCHAR(64) NOT NULL,
    task_id VARCHAR(255),
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (app_id)
);

CREATE TABLE lifecycle_tasks (
    id VARCHAR(255) NOT NULL,
    owner_id VARCHAR(255) NOT NULL,
    instance_id VARCHAR(255) NOT NULL,
    action VARCHAR(64) NOT NULL,
    status VARCHAR(32) NOT NULL,
    app_id VARCHAR(255) NOT NULL,
    agent_id VARCHAR(255) NOT NULL,
    version VARCHAR(255) NOT NULL,
    idempotency_key VARCHAR(255),
    payload JSONB NOT NULL,
    attempts INTEGER NOT NULL,
    lease_owner VARCHAR(255),
    lease_expires_at TIMESTAMP WITH TIME ZONE,
    result_code VARCHAR(64),
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id),
    CONSTRAINT uq_lifecycle_tasks_owner_idempotency UNIQUE (owner_id, idempotency_key)
);

CREATE INDEX ix_lifecycle_tasks_instance_id ON lifecycle_tasks (instance_id);

CREATE INDEX ix_lifecycle_tasks_status_created ON lifecycle_tasks (status, created_at);

CREATE TABLE outbox_events (
    id VARCHAR(255) NOT NULL,
    event_type VARCHAR(128) NOT NULL,
    object_path VARCHAR(1024),
    checksum VARCHAR(128),
    payload JSONB NOT NULL,
    status VARCHAR(32) NOT NULL,
    attempts INTEGER NOT NULL,
    next_attempt_at TIMESTAMP WITH TIME ZONE,
    delivered_at TIMESTAMP WITH TIME ZONE,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id)
);

CREATE INDEX ix_outbox_events_status_retry ON outbox_events (status, next_attempt_at);

CREATE TABLE runtime_nodes (
    id VARCHAR(128) NOT NULL,
    node_key VARCHAR(255) NOT NULL,
    status VARCHAR(32) NOT NULL,
    last_seen_at TIMESTAMP WITH TIME ZONE,
    capacity JSONB NOT NULL,
    version INTEGER NOT NULL,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (node_key)
);

CREATE TABLE agent_instances (
    id VARCHAR(255) NOT NULL,
    owner_id VARCHAR(255) NOT NULL,
    node_id VARCHAR(128) NOT NULL,
    runtime_type VARCHAR(64) NOT NULL,
    profile_ref VARCHAR(1024) NOT NULL,
    workspace_ref VARCHAR(1024) NOT NULL,
    kind VARCHAR(64) NOT NULL,
    name VARCHAR(255) NOT NULL,
    port INTEGER NOT NULL,
    desired_state VARCHAR(32) NOT NULL,
    observed_state VARCHAR(32) NOT NULL,
    revision INTEGER NOT NULL,
    config_json JSONB NOT NULL,
    pid INTEGER,
    last_error TEXT,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id),
    FOREIGN KEY(node_id) REFERENCES runtime_nodes (id),
    CONSTRAINT uq_agent_instances_node_port UNIQUE (node_id, port)
);

CREATE INDEX ix_agent_instances_owner_id ON agent_instances (owner_id);

CREATE TABLE task_events (
    id VARCHAR(255) NOT NULL,
    task_id VARCHAR(255) NOT NULL,
    event_type VARCHAR(128) NOT NULL,
    metadata_json JSONB NOT NULL,
    request_id VARCHAR(255),
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id),
    FOREIGN KEY(task_id) REFERENCES lifecycle_tasks (id) ON DELETE CASCADE
);

CREATE INDEX ix_task_events_task_id ON task_events (task_id);

CREATE TABLE instance_configs (
    instance_id VARCHAR(255) NOT NULL,
    revision INTEGER NOT NULL,
    config_json JSONB NOT NULL,
    secret_refs JSONB NOT NULL,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (instance_id, revision),
    FOREIGN KEY(instance_id) REFERENCES agent_instances (id) ON DELETE CASCADE
);

INSERT INTO alembic_version (version_num) VALUES ('0001_initial') RETURNING alembic_version.version_num;
