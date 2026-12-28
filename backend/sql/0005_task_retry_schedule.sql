ALTER TABLE lifecycle_tasks ADD COLUMN next_attempt_at TIMESTAMP WITH TIME ZONE;

CREATE INDEX ix_lifecycle_tasks_next_attempt_at ON lifecycle_tasks (status, next_attempt_at, created_at);

UPDATE alembic_version SET version_num='0005_task_retry_schedule' WHERE alembic_version.version_num = '0004_owner_mirrors';
