-- Monitoring consent is independent of the machine's own scheduler.
CREATE TABLE machine_system_tasks (
    hub_id varchar(128) NOT NULL REFERENCES machine_hubs(id) ON DELETE CASCADE,
    task_id varchar(68) NOT NULL,
    revision varchar(36) NOT NULL,
    summary jsonb NOT NULL,
    adopted_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (hub_id,task_id)
);
-- A watch may be explicitly withdrawn while a missing-plan incident is open.
ALTER TABLE machine_alert_incidents ADD COLUMN monitoring_ended boolean NOT NULL DEFAULT false;
UPDATE alembic_version SET version_num='0019_system_tasks' WHERE version_num='0018_machine_alerts';
