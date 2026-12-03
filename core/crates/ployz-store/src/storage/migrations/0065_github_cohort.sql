ALTER TABLE config_github_attempt ADD COLUMN starts_recorded_at BIGINT;
CREATE TABLE config_github_cohort (
    run_id BIGINT PRIMARY KEY,
    closed_at BIGINT NOT NULL
);
