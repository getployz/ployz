mod agent_call_cli;
mod build_cli;
mod build_layer3;
mod certificates_cluster;
mod cli_shape;
#[path = "cloud_init/main.rs"]
mod cloud_init;
mod config_cli;
#[path = "connect/main.rs"]
mod connect;
mod context;
mod context_cli;
mod ctx_show;
mod deploy_client;
mod deploy_follow;
mod deploy_plan;
mod drain_cluster;
mod enrollment_local;
mod fake_fleet;
mod ingress_cluster;
mod internal_dns_cluster;
mod login_cli;
mod mcp_cli;
mod operator_cluster;
mod org_approval_cli;
mod output_contract;
mod project_file_cli;
mod published_cli;
mod published_parity;
mod service_cluster;
mod setup_cli;
mod stderr_log;
mod store_deploy_cluster;
mod support {
    pub(crate) mod big_stack;
    pub(crate) mod ci_key;
    pub(crate) mod containers;
    pub(crate) mod inspect_telemetry;
    pub(crate) mod memory;
}
mod template_cli;
mod version_cli;
mod volume_layer3;
mod workflow_layer3;
