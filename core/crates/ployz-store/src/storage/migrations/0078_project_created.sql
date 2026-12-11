-- When each Project was created. Projects from before this take their first Save or Deployment.
ALTER TABLE config_project ADD COLUMN created_at BIGINT;
UPDATE config_project SET created_at = (
    SELECT MIN(s.saved_at) FROM config_saved s
    JOIN config_environment e ON e.id = s.environment_id
    WHERE e.project_id = config_project.id
);
UPDATE config_project SET created_at = (
    SELECT MIN(d.admitted) FROM config_deployment d
    JOIN config_environment e ON e.id = d.environment_id
    WHERE e.project_id = config_project.id
)
WHERE (
    SELECT MIN(d.admitted) FROM config_deployment d
    JOIN config_environment e ON e.id = d.environment_id
    WHERE e.project_id = config_project.id
) < COALESCE(created_at, 9223372036854775807);
