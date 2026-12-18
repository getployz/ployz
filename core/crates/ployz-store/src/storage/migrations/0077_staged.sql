CREATE TABLE config_staged (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    staged_by TEXT NOT NULL,
    at BIGINT NOT NULL,
    PRIMARY KEY (environment_id, key)
);
ALTER TABLE config_deployment ADD COLUMN staged_by TEXT;
