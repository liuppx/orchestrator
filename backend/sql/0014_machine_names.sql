-- Names belong to the control plane. A heartbeat replaces metadata_json entirely.
ALTER TABLE machine_hubs ADD COLUMN display_name VARCHAR(40);
CREATE UNIQUE INDEX uq_machine_display_name ON machine_hubs(display_name);
UPDATE alembic_version SET version_num='0014_machine_names' WHERE version_num='0013_cron_reports';
