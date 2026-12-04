ALTER TABLE config_build ADD COLUMN selected_commit TEXT;
ALTER TABLE config_build ADD COLUMN reuses_only BIGINT NOT NULL DEFAULT 0;
