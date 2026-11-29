-- Setup Commands go: a copy starts from its own empty data and never runs a seed command,
-- so neither an Environment's defaults for new Branches nor a Branch's own are kept.
ALTER TABLE config_environment DROP COLUMN branch_setup;
ALTER TABLE config_environment_branch DROP COLUMN setup;
