ALTER TABLE config_registry_credential
    ADD CONSTRAINT config_registry_credential_sealed_only CHECK (false);
ALTER TABLE config_deployment
    ADD CONSTRAINT config_deployment_no_credentials CHECK (credentials = '{}');
