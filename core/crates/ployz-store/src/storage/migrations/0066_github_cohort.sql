ALTER TABLE config_github_attempt ADD COLUMN starts_recorded_at BIGINT;
CREATE TABLE config_github_run (
    run_id BIGINT PRIMARY KEY,
    closed_at BIGINT,
    rerun_attempt BIGINT
);
