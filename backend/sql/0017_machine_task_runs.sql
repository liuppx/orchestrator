-- Latest execution and per-task history share the existing immutable event stream.
CREATE INDEX ix_machine_task_runs_recent
    ON machine_hub_events (hub_id, (payload->>'instance_id'), sequence DESC)
    WHERE event_type = 'scheduled_run' AND payload->>'runtime_type' = 'yeying-operations';

UPDATE alembic_version SET version_num='0017_machine_task_runs' WHERE version_num='0016_hub_credential_rotation';
