CREATE TABLE IF NOT EXISTS config_volume_forgotten_birth (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    volume_id TEXT NOT NULL,
    birth TEXT NOT NULL,
    PRIMARY KEY (environment_id, volume_id, birth)
);
