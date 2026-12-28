CREATE TABLE machine_hubs (
    id VARCHAR(128) NOT NULL,
    status VARCHAR(32) NOT NULL,
    protocol_version VARCHAR(16) NOT NULL,
    metadata_json JSONB NOT NULL,
    inventory_revision INTEGER NOT NULL,
    inventory_json JSONB NOT NULL,
    last_seen_at TIMESTAMP WITH TIME ZONE,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id)
);

CREATE TABLE machine_hub_credentials (
    id VARCHAR(36) NOT NULL,
    hub_id VARCHAR(128) NOT NULL,
    token_digest VARCHAR(64) NOT NULL,
    status VARCHAR(32) NOT NULL,
    expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
    last_used_at TIMESTAMP WITH TIME ZONE,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    revoked_at TIMESTAMP WITH TIME ZONE,
    PRIMARY KEY (id),
    FOREIGN KEY(hub_id) REFERENCES machine_hubs (id) ON DELETE CASCADE,
    UNIQUE (token_digest)
);

CREATE INDEX ix_machine_hub_credentials_hub_status ON machine_hub_credentials (hub_id, status);

CREATE TABLE machine_hub_commands (
    id VARCHAR(36) NOT NULL,
    hub_id VARCHAR(128) NOT NULL,
    target_instance_id VARCHAR(128) NOT NULL,
    runtime_type VARCHAR(64) NOT NULL,
    operation VARCHAR(64) NOT NULL,
    idempotency_key VARCHAR(128) NOT NULL,
    desired_revision INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    trace_id VARCHAR(128) NOT NULL,
    issued_at TIMESTAMP WITH TIME ZONE NOT NULL,
    expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
    lease_expires_at TIMESTAMP WITH TIME ZONE,
    status VARCHAR(32) NOT NULL,
    result_json JSONB NOT NULL,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id),
    FOREIGN KEY(hub_id) REFERENCES machine_hubs (id) ON DELETE CASCADE,
    CONSTRAINT uq_machine_hub_commands_hub_idempotency UNIQUE (hub_id, idempotency_key)
);

CREATE INDEX ix_machine_hub_commands_hub_status_expiry ON machine_hub_commands (hub_id, status, expires_at);

CREATE TABLE machine_hub_events (
    id VARCHAR(36) NOT NULL,
    hub_id VARCHAR(128) NOT NULL,
    event_id VARCHAR(36) NOT NULL,
    sequence INTEGER NOT NULL,
    event_type VARCHAR(64) NOT NULL,
    payload JSONB NOT NULL,
    occurred_at TIMESTAMP WITH TIME ZONE NOT NULL,
    received_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id),
    FOREIGN KEY(hub_id) REFERENCES machine_hubs (id) ON DELETE CASCADE,
    CONSTRAINT uq_machine_hub_events_hub_sequence UNIQUE (hub_id, sequence),
    CONSTRAINT uq_machine_hub_events_hub_event_id UNIQUE (hub_id, event_id)
);

UPDATE alembic_version SET version_num='0007_machine_hub_protocol' WHERE alembic_version.version_num = '0006_identity_login_sessions';
