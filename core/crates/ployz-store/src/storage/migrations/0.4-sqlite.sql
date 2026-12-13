CREATE TRIGGER config_registry_credential_sealed_only_insert
BEFORE INSERT ON config_registry_credential
BEGIN
    SELECT RAISE(ABORT, 'registry credentials are sealed on your device: update Ployz');
END;
CREATE TRIGGER config_registry_credential_sealed_only_update
BEFORE UPDATE ON config_registry_credential
BEGIN
    SELECT RAISE(ABORT, 'registry credentials are sealed on your device: update Ployz');
END;
CREATE TRIGGER config_deployment_no_credentials_insert
BEFORE INSERT ON config_deployment
WHEN NEW.credentials <> '{}'
BEGIN
    SELECT RAISE(ABORT, 'registry credentials are sealed on your device: update Ployz');
END;
CREATE TRIGGER config_deployment_no_credentials_update
BEFORE UPDATE OF credentials ON config_deployment
WHEN NEW.credentials <> '{}'
BEGIN
    SELECT RAISE(ABORT, 'registry credentials are sealed on your device: update Ployz');
END;
