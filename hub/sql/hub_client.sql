CREATE TABLE IF NOT EXISTS hub_client_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hub_client_commands (
    command_id TEXT PRIMARY KEY,
    payload_json TEXT NOT NULL,
    attempt INTEGER NOT NULL,
    status TEXT NOT NULL,
    result_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hub_client_events (
    sequence INTEGER PRIMARY KEY,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hub_client_runs (
    run_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL,
    runtime_type TEXT NOT NULL,
    scheduled_for TEXT NOT NULL,
    trigger TEXT NOT NULL,
    state TEXT NOT NULL,
    command_id TEXT,
    result_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(instance_id, scheduled_for)
);
INSERT OR IGNORE INTO hub_client_meta (key,value)
VALUES ('next_sequence','1'),('acked_sequence','0'),('inventory_revision','0');
