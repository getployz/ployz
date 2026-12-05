ALTER TABLE config_environment DROP COLUMN protected;
ALTER TABLE config_environment DROP COLUMN protections;
ALTER TABLE config_environment ADD COLUMN agent_deploys TEXT NOT NULL DEFAULT 'ask';
ALTER TABLE config_environment ADD COLUMN destructive_deploys TEXT NOT NULL DEFAULT 'ask';
