-- Protection is an Organization rule in Ployz Cloud now: Cloud says per call what it
-- asks of the caller, so the Store keeps no protection of its own.
ALTER TABLE config_environment DROP COLUMN protected;
ALTER TABLE config_environment DROP COLUMN protections;
