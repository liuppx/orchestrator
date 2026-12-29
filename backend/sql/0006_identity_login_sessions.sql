CREATE TABLE identity_login_sessions (
    id VARCHAR(128) NOT NULL,
    kind VARCHAR(32) NOT NULL,
    request_id VARCHAR(255),
    state VARCHAR(128),
    redirect_uri VARCHAR(1024),
    code_verifier VARCHAR(255),
    audience VARCHAR(1024),
    nonce VARCHAR(255),
    scopes JSON NOT NULL,
    status VARCHAR(32) NOT NULL,
    authorization_code VARCHAR(2048),
    did VARCHAR(255),
    wallet_address VARCHAR(64),
    error_message TEXT,
    expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (request_id),
    UNIQUE (state)
);

CREATE INDEX ix_identity_login_sessions_status_expires_at ON identity_login_sessions (status, expires_at);

UPDATE alembic_version SET version_num='0006_identity_login_sessions' WHERE alembic_version.version_num = '0005_task_retry_schedule';
