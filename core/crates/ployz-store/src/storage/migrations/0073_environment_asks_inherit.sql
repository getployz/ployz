ALTER TABLE config_environment ADD COLUMN agent_deploys_set TEXT;
ALTER TABLE config_environment ADD COLUMN destructive_deploys_set TEXT;
UPDATE config_environment SET agent_deploys_set = agent_deploys WHERE agent_deploys = 'allow';
UPDATE config_environment SET destructive_deploys_set = destructive_deploys WHERE destructive_deploys = 'allow';
ALTER TABLE config_environment DROP COLUMN agent_deploys;
ALTER TABLE config_environment DROP COLUMN destructive_deploys;
ALTER TABLE config_environment RENAME COLUMN agent_deploys_set TO agent_deploys;
ALTER TABLE config_environment RENAME COLUMN destructive_deploys_set TO destructive_deploys;
