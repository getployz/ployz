CREATE TABLE config_auto_deploy_rules (
    environment_id TEXT NOT NULL,
    rule_id TEXT NOT NULL,
    source TEXT NOT NULL,
    rule TEXT NOT NULL,
    generation BIGINT NOT NULL,
    ended BIGINT NOT NULL,
    PRIMARY KEY (environment_id, rule_id),
    UNIQUE (environment_id, source)
);
