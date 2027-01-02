-- Each revision is immutable. Only the latest is desired, never a fallback.
CREATE TABLE machine_task_publications (
    hub_id varchar(128) NOT NULL REFERENCES machine_hubs(id) ON DELETE CASCADE,
    template_id varchar(48) NOT NULL,
    revision integer NOT NULL CHECK (revision > 0),
    definition jsonb NOT NULL,
    published_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (hub_id, template_id, revision)
);
UPDATE alembic_version SET version_num='0020_machine_task_publications' WHERE version_num='0019_system_tasks';
