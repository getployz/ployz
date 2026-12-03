-- When a worker attempt had recorded how each of its Deployment's GitHub builds started,
-- in Unix seconds: a rule build's run checks in once every attempt that may follow it did.
ALTER TABLE config_github_attempt ADD COLUMN starts_recorded_at BIGINT;
-- Each GitHub run whose runner took its builds in one check-in, when it did: the run holds
-- those builds, and no later build follows it.
CREATE TABLE config_github_cohort (
    run_id BIGINT PRIMARY KEY,
    closed_at BIGINT NOT NULL
);
