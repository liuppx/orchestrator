-- External cron reports never enter the executable task or command queues.
CREATE TABLE machine_cron_reports (
    hub_id VARCHAR(128) NOT NULL REFERENCES machine_hubs(id) ON DELETE CASCADE,
    instance_id VARCHAR(128) NOT NULL,
    report_key VARCHAR(64) NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    report JSONB NOT NULL,
    PRIMARY KEY (hub_id, instance_id, report_key)
);
CREATE INDEX ix_cron_reports_recent
    ON machine_cron_reports (hub_id, instance_id, updated_at DESC, report_key DESC);
UPDATE alembic_version SET version_num='0013_cron_reports' WHERE version_num='0012_machine_enrollment';
