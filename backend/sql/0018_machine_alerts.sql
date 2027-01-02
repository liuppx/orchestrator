-- Keep separate episodes when the same condition returns after recovery.
CREATE TABLE machine_alert_incidents (
    id varchar(36) PRIMARY KEY,
    hub_id varchar(128) NOT NULL REFERENCES machine_hubs(id) ON DELETE CASCADE,
    alert_key text NOT NULL,
    alert jsonb NOT NULL,
    opened_at timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    occurrences bigint NOT NULL DEFAULT 1,
    unverified boolean NOT NULL DEFAULT false,
    acknowledged_at timestamptz,
    silenced_until timestamptz,
    resolved_at timestamptz,
    revision integer NOT NULL DEFAULT 1,
    next_notification_at timestamptz NOT NULL DEFAULT now(),
    notified_destination text
);
CREATE UNIQUE INDEX uq_machine_alert_open ON machine_alert_incidents(hub_id, alert_key)
    WHERE resolved_at IS NULL;
CREATE INDEX ix_machine_alert_history ON machine_alert_incidents(hub_id, resolved_at DESC)
    WHERE resolved_at IS NOT NULL;

-- One current delivery per incident. Replace obsolete retries on state changes.
CREATE TABLE machine_alert_deliveries (
    incident_id varchar(36) PRIMARY KEY REFERENCES machine_alert_incidents(id) ON DELETE CASCADE,
    event_id varchar(36) NOT NULL UNIQUE,
    destination text NOT NULL,
    payload jsonb NOT NULL,
    status text NOT NULL CHECK (status IN ('pending','sent','failed','cancelled')),
    attempts integer NOT NULL DEFAULT 0,
    available_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ix_machine_alert_delivery_due ON machine_alert_deliveries(available_at)
    WHERE status='pending';

UPDATE alembic_version SET version_num='0018_machine_alerts' WHERE version_num='0017_machine_task_runs';
