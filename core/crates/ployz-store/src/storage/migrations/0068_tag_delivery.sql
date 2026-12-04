CREATE TABLE config_tag_delivery (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    tag TEXT NOT NULL,
    digest TEXT NOT NULL,
    PRIMARY KEY (environment_id, tag)
);
