CREATE TABLE config_project (
    id TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL,
    name TEXT NOT NULL,
    default_environment_id TEXT NOT NULL,
    UNIQUE (organization_id, name)
);

CREATE TABLE config_environment (
    id TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL,
    project_id TEXT NOT NULL REFERENCES config_project (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    working_revision BIGINT NOT NULL,
    working TEXT NOT NULL,
    removed TEXT NOT NULL DEFAULT '{}',
    copied_from TEXT,
    agent_deploys TEXT,
    destructive_deploys TEXT,
    cluster_forgotten_at BIGINT,
    UNIQUE (project_id, name)
);

CREATE TABLE config_deployment (
    id TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL,
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    number BIGINT,
    status TEXT NOT NULL,
    saved_revision BIGINT NOT NULL,
    services TEXT NOT NULL,
    nodes TEXT NOT NULL,
    namespace TEXT NOT NULL,
    run TEXT NOT NULL,
    credentials TEXT NOT NULL,
    upload TEXT,
    cluster_domain TEXT,
    admitted BIGINT NOT NULL,
    admitted_by TEXT,
    runner TEXT,
    lease BIGINT NOT NULL DEFAULT 0,
    started BIGINT,
    ended BIGINT,
    message TEXT,
    push_repository_id BIGINT,
    push_branch TEXT,
    push_head TEXT,
    push_services TEXT,
    listed BIGINT NOT NULL,
    service_uploads TEXT,
    admitted_by_user TEXT,
    deploy_approval TEXT,
    preview_review TEXT,
    awaits_approval BIGINT NOT NULL DEFAULT 0,
    teardown TEXT,
    ran TEXT,
    logins TEXT NOT NULL DEFAULT '{}',
    cleanup_status TEXT
    CHECK (cleanup_status IN ('pending', 'unconfirmed', 'done')),
    cleanup_deadline BIGINT,
    UNIQUE (environment_id, number)
);

CREATE TABLE config_node_introduction (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    organization_id TEXT NOT NULL,
    node_type TEXT NOT NULL,
    node TEXT NOT NULL,
    PRIMARY KEY (environment_id, node_id)
);

CREATE TABLE config_create (
    id TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL,
    command TEXT NOT NULL,
    written TEXT NOT NULL
);

CREATE TABLE config_saved (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    revision BIGINT NOT NULL,
    organization_id TEXT NOT NULL,
    intent TEXT NOT NULL,
    message TEXT,
    saved_by TEXT,
    saved_at BIGINT,
    accepted_losses TEXT,
    value_changes TEXT,
    PRIMARY KEY (environment_id, revision)
);

CREATE TABLE config_namespace (
    organization_id TEXT NOT NULL,
    namespace TEXT NOT NULL,
    environment_id TEXT NOT NULL UNIQUE REFERENCES config_environment (id) ON DELETE CASCADE,
    PRIMARY KEY (organization_id, namespace)
);

CREATE TABLE config_applied (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    organization_id TEXT NOT NULL,
    deployment_id TEXT NOT NULL REFERENCES config_deployment (id) ON DELETE CASCADE,
    node_type TEXT NOT NULL,
    node TEXT NOT NULL,
    region TEXT,
    PRIMARY KEY (environment_id, node_id)
);

CREATE TABLE config_registry_credential (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    service_id TEXT NOT NULL,
    organization_id TEXT NOT NULL,
    credential TEXT NOT NULL,
    PRIMARY KEY (environment_id, service_id)
);

CREATE TABLE config_build_receipt (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    service TEXT NOT NULL,
    organization_id TEXT NOT NULL,
    receipt TEXT NOT NULL,
    PRIMARY KEY (environment_id, service)
);

CREATE TABLE config_build (
    deployment_id TEXT NOT NULL REFERENCES config_deployment (id) ON DELETE CASCADE,
    service TEXT NOT NULL,
    organization_id TEXT NOT NULL,
    commit_sha TEXT,
    status TEXT NOT NULL,
    message TEXT,
    log TEXT NOT NULL,
    github TEXT,
    started BIGINT,
    finished BIGINT,
    server TEXT,
    github_skipped TEXT,
    interrupted BIGINT NOT NULL DEFAULT 0,
    receipt TEXT,
    image_token TEXT,
    commit_approval TEXT,
    verified TEXT,
    attempt TEXT,
    reservable BIGINT NOT NULL DEFAULT 0,
    selected_commit TEXT,
    reuses_only BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (deployment_id, service)
);

CREATE TABLE config_service_policy (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    service_id TEXT NOT NULL,
    organization_id TEXT NOT NULL,
    policy TEXT NOT NULL,
    PRIMARY KEY (environment_id, service_id)
);

CREATE TABLE config_branch (
    organization_id TEXT NOT NULL,
    repository_id BIGINT NOT NULL,
    branch TEXT NOT NULL,
    head TEXT,
    PRIMARY KEY (organization_id, repository_id, branch)
);

CREATE TABLE config_check_suite (
    organization_id TEXT NOT NULL,
    repository_id BIGINT NOT NULL,
    suite BIGINT NOT NULL,
    head TEXT NOT NULL,
    status TEXT NOT NULL,
    conclusion TEXT,
    updated TEXT NOT NULL,
    PRIMARY KEY (organization_id, repository_id, suite)
);

CREATE TABLE config_build_order (
    organization_id TEXT PRIMARY KEY,
    build_order TEXT NOT NULL
);

CREATE TABLE config_pr_plan (
    project_id TEXT NOT NULL REFERENCES config_project (id) ON DELETE CASCADE,
    repository_id BIGINT NOT NULL,
    organization_id TEXT NOT NULL,
    repository TEXT NOT NULL,
    plan TEXT NOT NULL,
    PRIMARY KEY (project_id, repository_id)
);

CREATE TABLE config_pull_request (
    organization_id TEXT NOT NULL,
    repository_id BIGINT NOT NULL,
    number BIGINT NOT NULL,
    facts TEXT NOT NULL,
    updated TEXT NOT NULL,
    merged TEXT,
    standing TEXT,
    phase TEXT,
    PRIMARY KEY (organization_id, repository_id, number)
);

CREATE TABLE config_pr_environment (
    environment_id TEXT PRIMARY KEY REFERENCES config_environment (id) ON DELETE CASCADE,
    organization_id TEXT NOT NULL,
    repository_id BIGINT NOT NULL,
    number BIGINT NOT NULL
,
    start_from_id TEXT);

CREATE TABLE config_volume_storage (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    volume_id TEXT NOT NULL,
    storage TEXT NOT NULL,
    PRIMARY KEY (environment_id, volume_id)
);

CREATE TABLE config_deployment_row (
    deployment_id TEXT NOT NULL REFERENCES config_deployment (id) ON DELETE CASCADE,
    service TEXT NOT NULL,
    machine TEXT NOT NULL,
    organization_id TEXT NOT NULL,
    server TEXT NOT NULL,
    state TEXT NOT NULL,
    started BIGINT,
    finished BIGINT,
    history TEXT,
    PRIMARY KEY (deployment_id, service, machine)
);

CREATE TABLE config_removal_mark (
    id TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL,
    environment_id TEXT REFERENCES config_environment (id) ON DELETE SET NULL,
    project_id TEXT REFERENCES config_project (id) ON DELETE SET NULL,
    target_name TEXT NOT NULL,
    by TEXT NOT NULL,
    at BIGINT NOT NULL,
    retried BIGINT NOT NULL,
    state TEXT NOT NULL,
    accepted TEXT NOT NULL,
    members TEXT NOT NULL,
    evidence TEXT NOT NULL,
    residuals TEXT NOT NULL,
    teardown TEXT,
    deletes_at BIGINT,
    CHECK ((environment_id IS NULL) <> (project_id IS NULL) OR state <> 'removing')
);

CREATE TABLE config_sealed_variable (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    service_id TEXT NOT NULL,
    variable_id TEXT NOT NULL,
    key TEXT NOT NULL,
    PRIMARY KEY (environment_id, service_id, variable_id, key)
);

CREATE TABLE config_region_name (
    organization_id TEXT NOT NULL,
    key TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (organization_id, key)
);

CREATE TABLE config_service_version (
    organization_id TEXT NOT NULL,
    namespace TEXT NOT NULL,
    service TEXT NOT NULL,
    digest TEXT NOT NULL,
    statement_hash TEXT NOT NULL,
    statement TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    parent TEXT,
    PRIMARY KEY (organization_id, namespace, service, digest, statement_hash)
);

CREATE TABLE config_volume_birth (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    volume_id TEXT NOT NULL,
    birth TEXT NOT NULL,
    PRIMARY KEY (environment_id, volume_id)
);

CREATE TABLE config_volume_first_copy (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    volume_id TEXT NOT NULL,
    machine_id TEXT NOT NULL,
    PRIMARY KEY (environment_id, volume_id)
);

CREATE TABLE config_registry_login (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    service_id TEXT NOT NULL,
    organization_id TEXT NOT NULL,
    login TEXT NOT NULL,
    PRIMARY KEY (environment_id, service_id)
);

CREATE TABLE config_deployment_step (
    deployment_id TEXT NOT NULL REFERENCES config_deployment (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    service TEXT NOT NULL,
    organization_id TEXT NOT NULL,
    started BIGINT NOT NULL,
    ended BIGINT,
    PRIMARY KEY (deployment_id, name, service)
);

CREATE TABLE config_github_attempt (
    deployment_id TEXT NOT NULL REFERENCES config_deployment (id) ON DELETE CASCADE,
    runner TEXT NOT NULL,
    number BIGINT NOT NULL,
    starts_recorded_at BIGINT,
    PRIMARY KEY (deployment_id, runner)
);

CREATE TABLE config_github_cancel (
    run_id BIGINT PRIMARY KEY,
    deployment_id TEXT NOT NULL,
    service TEXT NOT NULL,
    run TEXT NOT NULL,
    turn BIGINT NOT NULL
);

CREATE TABLE config_image_observation (
    organization_id TEXT NOT NULL,
    tag TEXT NOT NULL,
    digest TEXT NOT NULL,
    checked_at BIGINT NOT NULL,
    changed_at BIGINT NOT NULL,
    PRIMARY KEY (organization_id, tag)
);

CREATE TABLE config_github_run (
    run_id BIGINT PRIMARY KEY,
    closed_at BIGINT,
    rerun_attempt BIGINT
);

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

CREATE TABLE config_tag_delivery (
    environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    tag TEXT NOT NULL,
    digest TEXT NOT NULL,
    PRIMARY KEY (environment_id, tag)
);

CREATE UNIQUE INDEX config_removal_mark_environment
    ON config_removal_mark (environment_id) WHERE state <> 'removed';

CREATE UNIQUE INDEX config_removal_mark_project
    ON config_removal_mark (project_id) WHERE state <> 'removed';

CREATE UNIQUE INDEX config_deployment_hold_branch
    ON config_deployment (environment_id, push_repository_id, push_branch)
    WHERE status = 'waiting_for_ci';

CREATE INDEX config_deployment_hold_head
    ON config_deployment (organization_id, push_repository_id, push_head)
    WHERE status = 'waiting_for_ci';

CREATE INDEX config_check_suite_head ON config_check_suite (organization_id, repository_id, head);

CREATE INDEX config_deployment_in_flight ON config_deployment (environment_id, number)
    WHERE status IN ('queued', 'running', 'cancelling');

CREATE UNIQUE INDEX config_github_attempt_number ON config_github_attempt (deployment_id, number);

CREATE INDEX config_github_cancel_turn ON config_github_cancel (turn, run_id);

CREATE UNIQUE INDEX config_deployment_listed ON config_deployment (environment_id, listed);
