DELETE FROM installed_agents AS legacy WHERE legacy.owner_id = 'project' AND EXISTS (  SELECT 1 FROM lifecycle_tasks AS task   WHERE task.id = legacy.task_id AND task.owner_id <> legacy.owner_id   AND EXISTS (    SELECT 1 FROM installed_agents AS scoped     WHERE scoped.owner_id = task.owner_id       AND scoped.app_id = legacy.app_id       AND scoped.task_id <> legacy.task_id  ));

UPDATE installed_agents SET owner_id = (SELECT owner_id FROM lifecycle_tasks WHERE lifecycle_tasks.id = installed_agents.task_id) WHERE task_id IS NOT NULL AND EXISTS (SELECT 1 FROM lifecycle_tasks WHERE lifecycle_tasks.id = installed_agents.task_id);

UPDATE alembic_version SET version_num='0003_installed_owner' WHERE alembic_version.version_num = '0002_task_leases';
