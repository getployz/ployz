//! Every compiled command: its place in the tree, its handler and what agents need
//! to know before calling it. `VERBS` is the only list.

use clap::{ArgMatches, Command};
use ployz_store::Permission;
use serde::Serialize;

#[cfg(feature = "verify-faults")]
use super::debug;
use super::{
    Error, account, approval, backup, build, catalog, cloud, cluster, completion, config,
    config_item, context, deploy, device, docs, domain, env, events, github, github_rule, ingress,
    key, link, login, mcp, metrics, open, operator, permissions, preview, private_access, project,
    project_file, project_init, recovery, region, review, server, service, template, trash, up,
    volume,
};
use crate::ui;
type Run = ui::Run<Error>;
use Approval::{Always, Depends, Never};

/// Whether a call can destroy something live, and so whether it needs approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Approval {
    /// A read, or an edit that only stages Working State.
    Never,
    /// Destroys a live thing at once.
    Always,
    /// Destroys whatever the plan it approves destroys.
    Depends,
}

/// Where a command can run: against Cloud, only on this device, or only inside Ployz.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Surface {
    Cloud,
    Local,
    Internal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Stdin {
    Only,
    OnDash,
    IfAbsent,
}

/// Whether a command prints a `--json` result. Refusers own a terminal session,
/// print shell code, or print the Cloud runner's own fixed JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Json {
    Result,
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeepsRunning {
    Never,
    Always,
    /// Only when this argument is given.
    With(&'static str),
}

#[derive(Clone, Copy)]
pub(crate) struct Verb {
    pub(crate) path: &'static str,
    pub(crate) command: fn(Command) -> Command,
    run: Run,
    pub(crate) approval: Approval,
    pub(crate) surface: Surface,
    pub(crate) json: Json,
    pub(crate) stdin: &'static [(&'static str, Stdin)],
    pub(crate) keeps_running: KeepsRunning,
    /// The `docs/user` page that shows how to call it, when one does.
    pub(crate) docs: Option<&'static str>,
    pub(crate) needs: Option<Permission>,
}

impl Verb {
    const fn new(
        path: &'static str,
        surface: Surface,
        approval: Approval,
        command: fn(Command) -> Command,
        run: Run,
    ) -> Self {
        Self {
            path,
            command,
            run,
            approval,
            surface,
            json: Json::Result,
            stdin: &[],
            keeps_running: KeepsRunning::Never,
            docs: None,
            needs: None,
        }
    }

    const fn cloud(
        path: &'static str,
        approval: Approval,
        command: fn(Command) -> Command,
        run: Run,
    ) -> Self {
        Self::new(path, Surface::Cloud, approval, command, run)
    }

    const fn local(
        path: &'static str,
        approval: Approval,
        command: fn(Command) -> Command,
        run: Run,
    ) -> Self {
        Self::new(path, Surface::Local, approval, command, run)
    }

    const fn internal(
        path: &'static str,
        approval: Approval,
        command: fn(Command) -> Command,
        run: Run,
    ) -> Self {
        Self::new(path, Surface::Internal, approval, command, run)
    }

    pub(crate) const fn output(&self) -> ui::Output {
        self.run.output()
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "dispatch: the command's own declared kind"
    )]
    pub(crate) fn call(&self, matches: &ArgMatches) -> Result<(), Error> {
        self.run.call(matches)
    }

    const fn refuses_json(self) -> Self {
        Self {
            json: Json::Refused,
            ..self
        }
    }

    const fn stdin(self, stdin: &'static [(&'static str, Stdin)]) -> Self {
        Self { stdin, ..self }
    }

    const fn keeps_running(self, keeps_running: KeepsRunning) -> Self {
        Self {
            keeps_running,
            ..self
        }
    }

    const fn docs(self, page: &'static str) -> Self {
        Self {
            docs: Some(page),
            ..self
        }
    }

    const fn needs(self, permission: Permission) -> Self {
        Self {
            needs: Some(permission),
            ..self
        }
    }
}

/// A parent with no handler of its own.
struct Group {
    path: &'static str,
    command: fn(Command) -> Command,
}

pub(crate) const APPROVAL_APPROVE: Verb = Verb::cloud(
    "approval approve",
    Depends,
    approval::approve_command,
    Run::Result(approval::approve),
)
.docs("account/organizations.md")
.needs(Permission::ApprovalsAnswer);
pub(crate) const APPROVAL_WAIT: Verb = Verb::cloud(
    "approval wait",
    Never,
    deploy::approval_wait_command,
    Run::Events(deploy::approval_wait),
)
.docs("cli/overview.md");
pub(crate) const BUILD: Verb =
    Verb::internal("build", Never, build::command, Run::Raw(build::build)).refuses_json();
pub(crate) const CLOUD_RESET: Verb = Verb::cloud(
    "cloud reset",
    Always,
    cloud::reset_command,
    Run::Result(cloud::reset),
);
pub(crate) const CLUSTER_NAME: Verb = Verb::cloud(
    "cluster name",
    Depends,
    cluster::name_command,
    Run::Result(cluster::name),
)
.docs("services/private-networking.md");
pub(crate) const COMPLETION: Verb = Verb::local(
    "completion",
    Never,
    crate::cli::completion,
    Run::Raw(completion),
)
.refuses_json()
.docs("cli/overview.md");
pub(crate) const CONFIG_ADD: Verb = Verb::cloud(
    "config add",
    Never,
    config_item::create_command,
    Run::Result(config_item::create),
)
.docs("reference/cli/config.md");
pub(crate) const CONFIG_INSPECT: Verb = Verb::cloud(
    "config inspect",
    Never,
    config_item::inspect_command,
    Run::Result(config_item::inspect),
)
.docs("reference/cli/config.md");
pub(crate) const CONFIG_LS: Verb = Verb::cloud(
    "config ls",
    Never,
    config_item::list_command,
    Run::Result(config_item::list),
)
.docs("reference/cli/config.md");
pub(crate) const CONFIG_MOUNT: Verb = Verb::cloud(
    "config mount",
    Never,
    config_item::mount_command,
    Run::Result(config_item::mount),
)
.docs("reference/cli/config.md");
pub(crate) const CONFIG_PUT: Verb = Verb::cloud(
    "config put",
    Never,
    config_item::put_command,
    Run::Result(config_item::put),
)
.stdin(&[("--from", Stdin::IfAbsent)])
.docs("services/configs.md");
pub(crate) const CONFIG_RENAME: Verb = Verb::cloud(
    "config rename",
    Never,
    config_item::rename_command,
    Run::Result(config_item::rename),
)
.docs("reference/cli/config.md");
pub(crate) const CONFIG_RM: Verb = Verb::cloud(
    "config rm",
    Never,
    config_item::delete_command,
    Run::Result(config_item::delete),
)
.docs("reference/cli/config.md");
pub(crate) const CONFIG_RM_FILE: Verb = Verb::cloud(
    "config rm-file",
    Never,
    config_item::remove_file_command,
    Run::Result(config_item::remove_file),
)
.docs("reference/cli/config.md");
pub(crate) const CONFIG_UNMOUNT: Verb = Verb::cloud(
    "config unmount",
    Never,
    config_item::unmount_command,
    Run::Result(config_item::unmount),
)
.docs("reference/cli/config.md");
pub(crate) const CTX: Verb =
    Verb::local("ctx", Never, context::command, Run::Result(link::show)).docs("cli/overview.md");
pub(crate) const CTX_LS: Verb = Verb::local(
    "ctx ls",
    Never,
    context::list_command,
    Run::Result(context::list),
);
pub(crate) const CTX_RM: Verb = Verb::local(
    "ctx rm",
    Never,
    context::remove_command,
    Run::Result(context::remove),
);
pub(crate) const CTX_USE: Verb = Verb::local(
    "ctx use",
    Never,
    context::select_command,
    Run::Result(context::select),
)
.docs("cli/overview.md");
#[cfg(feature = "verify-faults")]
pub(crate) const DEBUG_LOCAL_RPC: Verb = Verb::internal(
    "debug local-rpc",
    Never,
    debug::local_rpc_command,
    Run::Result(debug::local_rpc),
);
#[cfg(feature = "verify-faults")]
pub(crate) const DEBUG_RUNTIME_ROWS: Verb = Verb::internal(
    "debug runtime-rows",
    Never,
    debug::runtime_rows_command,
    Run::Lines(debug::runtime_rows),
);
#[cfg(feature = "verify-faults")]
pub(crate) const DEBUG_VOLUME_RPC: Verb = Verb::internal(
    "debug volume-rpc",
    Never,
    debug::volume_rpc_command,
    Run::Result(debug::volume_rpc),
);
pub(crate) const DEPLOY: Verb = Verb::cloud(
    "deploy",
    Depends,
    deploy::deploy_command,
    Run::Events(deploy::deploy),
)
.docs("deploy/deployments.md")
.needs(Permission::ChangesDeploy);
pub(crate) const DEPLOYMENT_CANCEL: Verb = Verb::cloud(
    "deployment cancel",
    Never,
    deploy::cancel_command,
    Run::Result(deploy::cancel),
)
.needs(Permission::ChangesDeploy);
pub(crate) const DEPLOYMENT_FOLLOW: Verb = Verb::cloud(
    "deployment follow",
    Never,
    deploy::follow_command,
    Run::Events(deploy::resume_follow),
)
.docs("cli/overview.md");
pub(crate) const DEPLOYMENT_LS: Verb = Verb::cloud(
    "deployment ls",
    Never,
    deploy::ls_command,
    Run::Result(deploy::ls),
)
.docs("cli/overview.md");
pub(crate) const DEPLOYMENT_REDEPLOY: Verb = Verb::cloud(
    "deployment redeploy",
    Depends,
    deploy::redeploy_command,
    Run::Events(deploy::redeploy),
)
.docs("cli/overview.md")
.needs(Permission::ChangesDeploy);
pub(crate) const DEPLOYMENT_SHOW: Verb = Verb::cloud(
    "deployment show",
    Never,
    deploy::show_command,
    Run::Result(deploy::show),
)
.docs("troubleshooting/deployments.md");
pub(crate) const DEPLOYMENT_START: Verb = Verb::cloud(
    "deployment start",
    Never,
    deploy::start_command,
    Run::Events(deploy::start),
)
.needs(Permission::ChangesDeploy);
pub(crate) const DEVICE_APPROVE: Verb = Verb::local(
    "device approve",
    Always,
    device::approve_command,
    Run::Result(device::approve),
)
.docs("servers/devices-and-keys.md");
pub(crate) const DEVICE_LS: Verb = Verb::local(
    "device ls",
    Never,
    device::list_command,
    Run::Result(device::list),
)
.docs("servers/devices-and-keys.md");
pub(crate) const DEVICE_PIN: Verb = Verb::cloud(
    "device pin",
    Never,
    device::pin_command,
    Run::Result(device::pin),
)
.docs("servers/devices-and-keys.md");
pub(crate) const DEVICE_RM: Verb = Verb::local(
    "device rm",
    Always,
    device::remove_command,
    Run::Result(device::remove),
)
.docs("servers/devices-and-keys.md");
pub(crate) const KEY_ADD: Verb =
    Verb::local("key add", Always, key::add_command, Run::Result(key::add))
        .docs("servers/devices-and-keys.md");
pub(crate) const KEY_LS: Verb =
    Verb::local("key ls", Never, key::list_command, Run::Result(key::list))
        .docs("servers/devices-and-keys.md");
pub(crate) const KEY_RM: Verb = Verb::local(
    "key rm",
    Always,
    key::remove_command,
    Run::Result(key::remove),
)
.docs("servers/devices-and-keys.md");
pub(crate) const KEY_ROTATE: Verb = Verb::local(
    "key rotate",
    Always,
    key::rotate_command,
    Run::Events(key::rotate),
)
.docs("servers/devices-and-keys.md");
pub(crate) const KEY_SCOPE: Verb = Verb::local(
    "key scope",
    Always,
    key::scope_command,
    Run::Result(key::scope),
)
.docs("servers/devices-and-keys.md");
pub(crate) const DIFF: Verb = Verb::cloud(
    "diff",
    Never,
    review::diff_command,
    Run::Result(review::diff),
)
.docs("reference/service-settings.md");
pub(crate) const DISCARD: Verb = Verb::cloud(
    "discard",
    Never,
    review::discard_command,
    Run::Result(review::discard),
)
.docs("reference/service-settings.md");
pub(crate) const DOCS: Verb =
    Verb::local("docs", Never, docs::command, Run::Result(docs::run)).docs("cli/overview.md");
pub(crate) const DOMAIN_ADD: Verb = Verb::cloud(
    "domain add",
    Never,
    domain::add_command,
    Run::Result(domain::add),
)
.docs("services/domains.md");
pub(crate) const DOMAIN_CHECK: Verb = Verb::cloud(
    "domain check",
    Never,
    domain::check_command,
    Run::Result(domain::check),
)
.docs("services/domains.md");
pub(crate) const DOMAIN_LS: Verb = Verb::cloud(
    "domain ls",
    Never,
    domain::list_command,
    Run::Result(domain::list),
)
.docs("services/domains.md");
pub(crate) const DOMAIN_RM: Verb = Verb::cloud(
    "domain rm",
    Never,
    domain::remove_command,
    Run::Result(domain::remove),
);
pub(crate) const DOMAIN_SET: Verb = Verb::cloud(
    "domain set",
    Never,
    domain::set_command,
    Run::Result(domain::set),
)
.docs("services/domains.md");
pub(crate) const ENV_ASKS: Verb =
    Verb::cloud("env asks", Never, env::asks_command, Run::Result(env::asks))
        .docs("environments/environments.md")
        .needs(Permission::EnvironmentsApprovals);
pub(crate) const ENV_DEFAULT: Verb = Verb::cloud(
    "env default",
    Never,
    env::default_command,
    Run::Result(env::default),
)
.needs(Permission::ProjectEdit)
.docs("reference/cli/env.md");
pub(crate) const ENV_LS: Verb =
    Verb::cloud("env ls", Never, env::ls_command, Run::Result(env::ls)).docs("cli/overview.md");
pub(crate) const ENV_NEW: Verb =
    Verb::cloud("env new", Never, env::new_command, Run::Result(env::new))
        .needs(Permission::EnvironmentCreate)
        .docs("environments/environments.md");
pub(crate) const ENV_PR: Verb =
    Verb::cloud("env pr", Depends, env::pr_command, Run::Result(env::pr::pr))
        .needs(Permission::ProjectEdit)
        .docs(PREVIEWS_DOCS);
pub(crate) const ENV_REGION: Verb = Verb::cloud(
    "env region",
    Never,
    env::region_command,
    Run::Result(env::region),
)
.docs("services/regions.md");
pub(crate) const ENV_RM: Verb =
    Verb::cloud("env rm", Always, env::rm_command, Run::Events(env::rm))
        .docs("cli/overview.md")
        .needs(Permission::EnvironmentDelete);
pub(crate) const ENV_RESTORE: Verb = Verb::cloud(
    "env restore",
    Never,
    env::restore_command,
    Run::Result(env::restore),
)
.docs("environments/environments.md")
.needs(Permission::ChangesDeploy);
pub(crate) const ENV_SHUTDOWN: Verb = Verb::cloud(
    "env shutdown",
    Always,
    env::shutdown_command,
    Run::Events(env::pr::shutdown),
)
.docs("account/organizations.md");
pub(crate) const ENV_SYNC: Verb = Verb::cloud(
    "env sync",
    Depends,
    env::sync_command,
    Run::Result(env::sync::sync),
)
.stdin(&[("--value", Stdin::Only)])
.docs("environments/environments.md");
pub(crate) const EXEC: Verb = Verb::cloud(
    "exec",
    Always,
    operator::exec_command,
    Run::Raw(operator::exec),
)
.refuses_json()
.docs("services/databases.md");
pub(crate) const EXPLAIN: Verb = Verb::cloud(
    "explain",
    Never,
    catalog::explain_command,
    Run::Result(catalog::explain),
)
.docs("reference/service-settings.md");
pub(crate) const GET: Verb =
    Verb::cloud("get", Never, config::get_command, Run::Result(config::get))
        .docs("reference/service-settings.md");
pub(crate) const GITHUB_CAT: Verb = Verb::cloud(
    "github cat",
    Never,
    github::cat_command,
    Run::Result(github::cat),
)
.docs("deploy/github.md");
pub(crate) const GITHUB_CONNECT: Verb = Verb::cloud(
    "github connect",
    Never,
    github::connect_command,
    Run::Result(github::connect),
)
.keeps_running(KeepsRunning::With("--wait"));
pub(crate) const GITHUB_DISCONNECT: Verb = Verb::cloud(
    "github disconnect",
    Always,
    github::disconnect_command,
    Run::Result(github::disconnect),
)
.docs("deploy/github.md");
pub(crate) const GITHUB_LS: Verb = Verb::cloud(
    "github ls",
    Never,
    github::list_command,
    Run::Result(github::list),
)
.docs("deploy/github.md");
pub(crate) const GITHUB_WORKFLOW: Verb = Verb::cloud(
    "github workflow",
    Never,
    github::workflow_command,
    Run::Result(github::workflow),
)
.docs("builds/where-builds-run.md");
pub(crate) const GITHUB_RULE_APPROVE: Verb = Verb::internal(
    "github rule approve",
    Never,
    github_rule::approve_command,
    Run::Result(github_rule::approve),
)
.docs("deploy/github.md");
pub(crate) const GITHUB_RULE_LS: Verb = Verb::cloud(
    "github rule ls",
    Never,
    github_rule::ls_command,
    Run::Result(github_rule::ls),
)
.docs("deploy/github.md");
pub(crate) const GITHUB_RULE_END: Verb = Verb::cloud(
    "github rule end",
    Never,
    github_rule::end_command,
    Run::Result(github_rule::end),
)
.docs("deploy/github.md");
pub(crate) const GITHUB_TREE: Verb = Verb::cloud(
    "github tree",
    Never,
    github::tree_command,
    Run::Result(github::tree),
)
.docs("deploy/github.md");
pub(crate) const HISTORY: Verb = Verb::cloud(
    "history",
    Never,
    review::history_command,
    Run::Result(review::history),
)
.docs("cli/overview.md");
pub(crate) const INGRESS: Verb = Verb::cloud(
    "ingress",
    Never,
    ingress::show_command,
    Run::Result(ingress::show),
)
.docs("services/cloudflare-tunnel.md");
pub(crate) const INGRESS_USE: Verb = Verb::cloud(
    "ingress use",
    Never,
    ingress::use_command,
    Run::Result(ingress::use_doors_on),
)
.stdin(&[
    ("--token-stdin", Stdin::Only),
    ("--cloudflare-token-stdin", Stdin::Only),
])
.docs("services/cloudflare-tunnel.md");
pub(crate) const PERMISSIONS: Verb = Verb::cloud(
    "permissions",
    Never,
    permissions::show_command,
    Run::Result(permissions::show),
)
.docs("account/permissions.md");
pub(crate) const PERMISSIONS_CHECK: Verb = Verb::cloud(
    "permissions check",
    Never,
    permissions::check_command,
    Run::Result(permissions::check),
)
.docs("account/permissions.md");
const PREVIEWS_DOCS: &str = "environments/preview-environments.md";
pub(crate) const PREVIEW_CLOSE: Verb = Verb::cloud(
    "preview close",
    Always,
    preview::close_command,
    Run::Result(preview::close),
)
.needs(Permission::ChangesDeploy)
.docs(PREVIEWS_DOCS);
pub(crate) const PREVIEW_DEPLOY: Verb = Verb::cloud(
    "preview deploy",
    Never,
    preview::deploy_command,
    Run::Result(preview::deploy),
)
.needs(Permission::ChangesDeploy)
.docs(PREVIEWS_DOCS);
pub(crate) const PREVIEW_LS: Verb = Verb::cloud(
    "preview ls",
    Never,
    preview::ls_command,
    Run::Result(preview::ls),
)
.docs(PREVIEWS_DOCS);
pub(crate) const PREVIEW_OFF: Verb = Verb::cloud(
    "preview off",
    Always,
    preview::off_command,
    Run::Result(preview::off),
)
.needs(Permission::ProjectEdit)
.docs(PREVIEWS_DOCS);
pub(crate) const PREVIEW_ON: Verb = Verb::cloud(
    "preview on",
    Always,
    preview::on_command,
    Run::Result(preview::on),
)
.needs(Permission::ProjectEdit)
.docs(PREVIEWS_DOCS);
pub(crate) const PRIVATE_ACCESS: Verb = Verb::cloud(
    "private-access",
    Never,
    private_access::show_command,
    Run::Result(private_access::show),
)
.docs("services/private-networking.md");
pub(crate) const PRIVATE_ACCESS_ON: Verb = Verb::cloud(
    "private-access on",
    Never,
    private_access::on_command,
    Run::Result(private_access::on),
)
.stdin(&[("--auth-key-stdin", Stdin::Only)])
.docs("services/private-networking.md");
pub(crate) const PRIVATE_ACCESS_OFF: Verb = Verb::cloud(
    "private-access off",
    Never,
    private_access::off_command,
    Run::Result(private_access::off),
)
.docs("services/private-networking.md");
pub(crate) const HISTORY_RESTORE: Verb = Verb::cloud(
    "history restore",
    Never,
    review::restore_command,
    Run::Result(review::history),
)
.docs("cli/overview.md");
pub(crate) const HISTORY_UNDO: Verb = Verb::cloud(
    "history undo",
    Never,
    review::undo_command,
    Run::Result(review::history),
)
.docs("cli/overview.md");
pub(crate) const LINK: Verb =
    Verb::local("link", Never, link::link_command, Run::Result(link::link)).docs("cli/overview.md");
pub(crate) const LOGIN: Verb = Verb::local(
    "login",
    Never,
    login::login_command,
    Run::Events(login::login),
)
.docs("account/security.md");
pub(crate) const LOGOUT: Verb = Verb::local(
    "logout",
    Never,
    login::logout_command,
    Run::Result(login::logout),
)
.docs("account/security.md");
pub(crate) const LOGS: Verb = Verb::cloud(
    "logs",
    Never,
    operator::logs_command,
    Run::Lines(operator::logs),
)
.keeps_running(KeepsRunning::With("--follow"))
.docs("observe/logs.md");
pub(crate) const MCP: Verb = Verb::local("mcp", Never, mcp::command, Run::Raw(mcp::serve))
    .refuses_json()
    .docs("cli/overview.md");
pub(crate) const EVENTS: Verb = Verb::cloud(
    "events",
    Never,
    events::command,
    Run::Result(events::events),
)
.docs("observe/activity.md");
pub(crate) const METRICS: Verb = Verb::cloud(
    "metrics",
    Never,
    metrics::command,
    Run::Result(metrics::metrics),
)
.docs("observe/metrics.md");
pub(crate) const OPEN: Verb =
    Verb::cloud("open", Never, open::command, Run::Result(open::open)).docs("services/domains.md");
pub(crate) const ORG_BUILD_ORDER: Verb = Verb::cloud(
    "org build-order",
    Depends,
    account::org_build_order_command,
    Run::Result(account::org_build_order),
)
.needs(Permission::OrgSettings)
.docs("builds/where-builds-run.md");
pub(crate) const ORG_LEAVE: Verb = Verb::cloud(
    "org leave",
    Always,
    account::org_leave_command,
    Run::Result(account::org_leave),
)
.docs("cli/overview.md");
pub(crate) const ORG_LS: Verb = Verb::cloud(
    "org ls",
    Never,
    account::org_list_command,
    Run::Result(account::org_list),
);
pub(crate) const ORG_NEW: Verb = Verb::cloud(
    "org new",
    Never,
    account::org_new_command,
    Run::Result(account::org_new),
)
.docs("account/organizations.md");
pub(crate) const ORG_RM: Verb = Verb::cloud(
    "org rm",
    Always,
    account::org_remove_command,
    Run::Result(account::org_remove),
)
.docs("account/organizations.md");
pub(crate) const ORG_USE: Verb = Verb::cloud(
    "org use",
    Never,
    account::org_use_command,
    Run::Result(account::org_use),
)
.docs("cli/overview.md");
pub(crate) const PROJECT_LS: Verb = Verb::cloud(
    "project ls",
    Never,
    project::ls_command,
    Run::Result(project::ls),
)
.docs("cli/overview.md");
pub(crate) const PROJECT_NEW: Verb = Verb::cloud(
    "project new",
    Never,
    project::new_command,
    Run::Result(project::new),
)
.needs(Permission::ProjectCreate)
.docs("account/try-without-an-account.md");
pub(crate) const PROJECT_RENAME: Verb = Verb::cloud(
    "project rename",
    Never,
    project::rename_command,
    Run::Result(project::rename),
)
.needs(Permission::ProjectEdit);
pub(crate) const PROJECT_RESTORE: Verb = Verb::cloud(
    "project restore",
    Never,
    project::restore_command,
    Run::Result(project::restore),
)
.docs("environments/environments.md")
.needs(Permission::ChangesDeploy);
pub(crate) const PROJECT_RM: Verb = Verb::cloud(
    "project rm",
    Always,
    project::rm_command,
    Run::Events(project::rm),
)
.docs("cli/overview.md")
.needs(Permission::ProjectDelete);
pub(crate) const PS: Verb = Verb::cloud(
    "ps",
    Never,
    operator::ps_command,
    Run::Result(service::processes),
)
.docs("troubleshooting/deployments.md");
pub(crate) const BACKUP_ADD: Verb = Verb::local(
    "backup add",
    Always,
    backup::add_command,
    Run::Result(backup::add),
)
.docs("services/backups.md")
.stdin(&[("--credentials-stdin", Stdin::Only)]);
pub(crate) const BACKUP_ADOPT: Verb = Verb::local(
    "backup adopt",
    Always,
    backup::adopt_command,
    Run::Result(backup::adopt),
)
.docs("servers/recovery-code.md")
.stdin(&[("--credentials-stdin", Stdin::Only)]);
pub(crate) const BACKUP_LIST: Verb = Verb::local(
    "backup list",
    Never,
    backup::list_command,
    Run::Result(backup::list),
)
.docs("services/backups.md");
pub(crate) const BACKUP_NOW: Verb = Verb::cloud(
    "backup now",
    Never,
    volume::backup::now_command,
    Run::Result(volume::backup::now),
)
.docs("services/backups.md");
pub(crate) const RECOVER: Verb = Verb::local(
    "recover",
    Never,
    recovery::recover_command,
    Run::Result(recovery::recover),
)
.stdin(&[("--code-stdin", Stdin::Only)])
.docs("servers/recovery-code.md");
pub(crate) const RECOVERY_ROTATE: Verb = Verb::cloud(
    "recovery rotate",
    Always,
    recovery::rotate_command,
    Run::Result(recovery::rotate),
)
.docs("servers/recovery-code.md");
pub(crate) const REGION_LS: Verb = Verb::cloud(
    "region ls",
    Never,
    region::ls_command,
    Run::Result(region::ls),
)
.docs("servers/manage-servers.md");
pub(crate) const REGION_RENAME: Verb = Verb::cloud(
    "region rename",
    Never,
    region::rename_command,
    Run::Result(region::rename),
)
.needs(Permission::ServersOperate)
.docs("servers/manage-servers.md");
pub(crate) const SCHEMA: Verb = Verb::cloud(
    "schema",
    Never,
    catalog::schema_command,
    Run::Result(catalog::schema),
)
.docs("cli/overview.md");
pub(crate) const SERVER_ADD: Verb = Verb::cloud(
    "server add",
    Depends,
    server::enroll::command,
    Run::Events(server::enroll::add),
)
.stdin(&[
    ("--token-stdin", Stdin::Only),
    ("--credentials-stdin", Stdin::Only),
])
.keeps_running(KeepsRunning::With("--wait"))
.docs("servers/add-a-server.md");
pub(crate) const SERVER_BUILD_CACHE_CLEAR: Verb = Verb::local(
    "server build-cache-clear",
    Never,
    server::clear_build_cache_command,
    Run::Result(server::clear_build_cache),
)
.docs("builds/build-resources-and-cache.md");
pub(crate) const SERVER_CLEAN: Verb = Verb::cloud(
    "server clean",
    Depends,
    server::clean::command,
    Run::Result(server::clean::clean),
)
.docs("servers/remove-a-server.md");
pub(crate) const SERVER_DRAIN: Verb = Verb::cloud(
    "server drain",
    Depends,
    server::drain_command,
    Run::Result(server::drain::drain),
)
.docs("servers/manage-servers.md");
pub(crate) const SERVER_FORGET: Verb = Verb::cloud(
    "server forget",
    Always,
    server::forget::command,
    Run::Result(server::forget::forget),
)
.docs("servers/remove-a-server.md");
pub(crate) const SERVER_JOINS: Verb = Verb::cloud(
    "server joins",
    Never,
    server::joins::command,
    Run::Result(server::joins::joins),
)
.docs("servers/add-a-server.md")
.needs(Permission::ServersAdd);
pub(crate) const SERVER_LOGS: Verb = Verb::cloud(
    "server logs",
    Never,
    server::machine_logs_command,
    Run::Lines(operator::machine_logs),
)
.keeps_running(KeepsRunning::With("--follow"));
pub(crate) const SERVER_LS: Verb = Verb::cloud(
    "server ls",
    Never,
    server::list_command,
    Run::Result(server::list),
)
.docs("servers/manage-servers.md");
pub(crate) const SERVER_RM: Verb = Verb::cloud(
    "server rm",
    Always,
    server::remove_command,
    Run::Result(server::remove),
)
.docs("servers/remove-a-server.md");
pub(crate) const SERVER_SET: Verb = Verb::cloud(
    "server set",
    Depends,
    server::set_command,
    Run::Result(server::set),
)
.docs("servers/manage-servers.md");
pub(crate) const SERVER_SHOW: Verb = Verb::cloud(
    "server show",
    Never,
    server::show_command,
    Run::Result(server::show),
)
.docs("servers/manage-servers.md");
pub(crate) const SERVER_UPGRADE: Verb = Verb::cloud(
    "server upgrade",
    Depends,
    server::upgrade_command,
    Run::Result(server::upgrade),
)
.docs("servers/upgrade-servers.md");
pub(crate) const SERVER_VOLUMES: Verb = Verb::cloud(
    "server volumes",
    Depends,
    server::volumes::command,
    Run::Result(server::volumes::volumes),
)
.docs("troubleshooting/servers.md");
pub(crate) const SERVER_UPGRADE_POLICY_SET: Verb = Verb::cloud(
    "server upgrade-policy set",
    Never,
    server::upgrade_policy::set_command,
    Run::Result(server::upgrade_policy::set),
)
.docs("servers/upgrade-servers.md");
pub(crate) const SERVICE_ADD: Verb = Verb::cloud(
    "service add",
    Never,
    service::authored::add_command,
    Run::Result(service::authored::add),
)
.docs("account/try-without-an-account.md");
pub(crate) const SERVICE_INSPECT: Verb = Verb::cloud(
    "service inspect",
    Never,
    service::authored::inspect_command,
    Run::Result(service::authored::inspect),
);
pub(crate) const SERVICE_LS: Verb = Verb::cloud(
    "service ls",
    Never,
    service::authored::list_command,
    Run::Result(service::authored::list),
)
.docs("cli/overview.md");
pub(crate) const SERVICE_MOVE: Verb = Verb::cloud(
    "service move",
    Never,
    service::move_copy::move_command,
    Run::Result(service::move_copy::move_copy),
)
.docs("services/scaling.md");
pub(crate) const SERVICE_PORT_FORWARD: Verb = Verb::cloud(
    "service port-forward",
    Never,
    service::port_forward_command,
    Run::Lines(operator::port_forward),
)
.keeps_running(KeepsRunning::Always)
.docs("services/databases.md");
pub(crate) const SERVICE_RENAME: Verb = Verb::cloud(
    "service rename",
    Never,
    service::authored::rename_command,
    Run::Result(service::authored::rename),
)
.docs("services/services.md");
pub(crate) const SERVICE_RESTART: Verb = Verb::cloud(
    "service restart",
    Never,
    service::restart_command,
    Run::Result(service::restart),
)
.docs("services/services.md");
pub(crate) const SERVICE_RM: Verb = Verb::cloud(
    "service rm",
    Never,
    service::authored::remove_command,
    Run::Result(service::authored::remove),
)
.docs("services/services.md");
pub(crate) const SERVICE_START: Verb = Verb::cloud(
    "service start",
    Never,
    service::start_command,
    Run::Result(service::start),
)
.docs("services/services.md");
pub(crate) const SERVICE_STOP: Verb = Verb::cloud(
    "service stop",
    Never,
    service::stop_command,
    Run::Result(service::stop),
)
.docs("services/services.md");
pub(crate) const SET: Verb =
    Verb::cloud("set", Never, config::set_command, Run::Result(config::set))
        .stdin(&[
            ("--from-env-file", Stdin::OnDash),
            ("--patch", Stdin::OnDash),
            ("--secret", Stdin::Only),
        ])
        .docs("reference/service-settings.md");
pub(crate) const STATUS: Verb = Verb::cloud(
    "status",
    Never,
    super::status::command,
    Run::Result(super::status::status),
)
.docs("cli/overview.md");
pub(crate) const UNSET: Verb = Verb::cloud(
    "unset",
    Never,
    config::unset_command,
    Run::Result(config::unset),
)
.docs("services/variables.md");
pub(crate) const UPDATE: Verb = Verb::cloud(
    "update",
    Never,
    config::update_command,
    Run::Result(config::update),
)
.docs("deploy/docker-image.md");
pub(crate) const UP: Verb = Verb::cloud("up", Depends, up::command, Run::Events(up::up));
pub(crate) const VOLUME_ADD: Verb = Verb::cloud(
    "volume add",
    Never,
    volume::add_command,
    Run::Result(volume::add),
)
.docs("services/volumes.md");
pub(crate) const VOLUME_INSPECT: Verb = Verb::cloud(
    "volume inspect",
    Never,
    volume::inspect_command,
    Run::Result(volume::inspect),
)
.docs("services/volumes.md");
pub(crate) const VOLUME_LS: Verb = Verb::cloud(
    "volume ls",
    Never,
    volume::list_command,
    Run::Result(volume::list),
)
.docs("services/volumes.md");
pub(crate) const VOLUME_MIRROR: Verb = Verb::cloud(
    "volume mirror",
    Never,
    volume::mirror::add_command,
    Run::Result(volume::mirror::add_verb),
)
.keeps_running(KeepsRunning::With("--wait"))
.docs("services/move-copy-or-restore-a-volume.md");
pub(crate) const VOLUME_MIRROR_LS: Verb = Verb::cloud(
    "volume mirror ls",
    Never,
    volume::mirror::list_command,
    Run::Result(volume::mirror::list),
)
.docs("services/move-copy-or-restore-a-volume.md");
pub(crate) const VOLUME_MIRROR_RM: Verb = Verb::cloud(
    "volume mirror rm",
    Always,
    volume::mirror::remove_command,
    Run::Result(volume::mirror::remove_verb),
)
.docs("services/move-copy-or-restore-a-volume.md");
pub(crate) const VOLUME_RENAME: Verb = Verb::cloud(
    "volume rename",
    Never,
    volume::rename_command,
    Run::Result(volume::rename),
);
pub(crate) const VOLUME_RESTORE: Verb = Verb::cloud(
    "volume restore",
    Never,
    volume::backup::restore_command,
    Run::Result(volume::backup::restore),
)
.docs("services/move-copy-or-restore-a-volume.md");
pub(crate) const VOLUME_RM: Verb = Verb::cloud(
    "volume rm",
    Never,
    volume::remove_command,
    Run::Result(volume::remove),
)
.docs("services/volumes.md");
pub(crate) const INIT: Verb = Verb::cloud(
    "init",
    Never,
    project_init::init_command,
    Run::Result(project_init::init),
)
.docs("cli/ployz-ts.md");
pub(crate) const PLAN: Verb = Verb::cloud(
    "plan",
    Never,
    project_file::plan_command,
    Run::Result(project_file::plan),
)
.docs("cli/ployz-ts.md");
pub(crate) const APPLY: Verb = Verb::cloud(
    "apply",
    Depends,
    project_file::apply_command,
    Run::Result(project_file::apply),
)
.docs("cli/ployz-ts.md");
pub(crate) const TEMPLATE_INSTALL: Verb = Verb::cloud(
    "template install",
    Never,
    template::install_command,
    Run::Result(template::install),
)
.docs("cli/templates.md")
.stdin(&[("--file", Stdin::OnDash), ("--secret-file", Stdin::OnDash)]);
pub(crate) const TEMPLATE_LS: Verb = Verb::local(
    "template ls",
    Never,
    template::list_command,
    Run::Result(template::list),
)
.docs("cli/templates.md");
pub(crate) const TEMPLATE_SHOW: Verb = Verb::local(
    "template show",
    Never,
    template::show_command,
    Run::Result(template::show),
)
.docs("cli/templates.md");
pub(crate) const TRASH_RM: Verb = Verb::cloud(
    "trash rm",
    Always,
    trash::rm_command,
    Run::Result(trash::rm),
)
.docs("environments/environments.md")
.needs(Permission::TrashDelete);
pub(crate) const VOLUME_ROLLBACK: Verb = Verb::cloud(
    "volume rollback",
    Always,
    volume::snapshot::rollback_command,
    Run::Result(volume::snapshot::rollback),
)
.docs("services/move-copy-or-restore-a-volume.md");
pub(crate) const VOLUME_SNAPSHOT: Verb = Verb::cloud(
    "volume snapshot",
    Never,
    volume::snapshot::command,
    Run::Result(volume::snapshot::run),
)
.docs("services/volumes.md");
pub(crate) const VOLUME_SNAPSHOTS: Verb = Verb::cloud(
    "volume snapshots",
    Never,
    volume::snapshot::list_command,
    Run::Result(volume::snapshot::list),
)
.docs("services/volumes.md");
pub(crate) const VOLUME_TRASH_EMPTY: Verb = Verb::local(
    "volume trash empty",
    Always,
    volume::trash::empty_command,
    Run::Result(volume::trash::empty),
)
.docs("services/volumes.md");
pub(crate) const VOLUME_TRASH_LS: Verb = Verb::local(
    "volume trash ls",
    Never,
    volume::trash::list_command,
    Run::Result(volume::trash::list),
)
.docs("services/volumes.md");
pub(crate) const VOLUME_TRASH_RESTORE: Verb = Verb::local(
    "volume trash restore",
    Always,
    volume::trash::restore_command,
    Run::Result(volume::trash::restore),
)
.docs("services/volumes.md");
pub(crate) const VOLUME_SET: Verb = Verb::cloud(
    "volume set",
    Depends,
    volume::set_command,
    Run::Result(volume::set),
)
.docs("services/volumes.md");

pub(crate) const VERBS: &[Verb] = &[
    APPLY,
    APPROVAL_APPROVE,
    APPROVAL_WAIT,
    BACKUP_ADD,
    BACKUP_ADOPT,
    BACKUP_LIST,
    BACKUP_NOW,
    BUILD,
    CLOUD_RESET,
    CLUSTER_NAME,
    COMPLETION,
    CONFIG_ADD,
    CONFIG_INSPECT,
    CONFIG_LS,
    CONFIG_MOUNT,
    CONFIG_PUT,
    CONFIG_RENAME,
    CONFIG_RM,
    CONFIG_RM_FILE,
    CONFIG_UNMOUNT,
    CTX,
    CTX_LS,
    CTX_RM,
    CTX_USE,
    #[cfg(feature = "verify-faults")]
    DEBUG_LOCAL_RPC,
    #[cfg(feature = "verify-faults")]
    DEBUG_RUNTIME_ROWS,
    #[cfg(feature = "verify-faults")]
    DEBUG_VOLUME_RPC,
    DEPLOY,
    DEPLOYMENT_CANCEL,
    DEPLOYMENT_FOLLOW,
    DEPLOYMENT_LS,
    DEPLOYMENT_REDEPLOY,
    DEPLOYMENT_SHOW,
    DEPLOYMENT_START,
    DEVICE_APPROVE,
    DEVICE_LS,
    DEVICE_PIN,
    DEVICE_RM,
    DIFF,
    DISCARD,
    DOCS,
    DOMAIN_ADD,
    DOMAIN_CHECK,
    DOMAIN_LS,
    DOMAIN_RM,
    DOMAIN_SET,
    ENV_ASKS,
    ENV_DEFAULT,
    ENV_LS,
    ENV_NEW,
    ENV_PR,
    ENV_REGION,
    ENV_RESTORE,
    ENV_RM,
    ENV_SHUTDOWN,
    ENV_SYNC,
    EVENTS,
    EXEC,
    EXPLAIN,
    GET,
    GITHUB_CAT,
    GITHUB_CONNECT,
    GITHUB_DISCONNECT,
    GITHUB_LS,
    GITHUB_RULE_APPROVE,
    GITHUB_RULE_END,
    GITHUB_RULE_LS,
    GITHUB_TREE,
    GITHUB_WORKFLOW,
    HISTORY,
    HISTORY_RESTORE,
    INGRESS,
    INGRESS_USE,
    INIT,
    HISTORY_UNDO,
    KEY_ADD,
    KEY_LS,
    KEY_RM,
    KEY_ROTATE,
    KEY_SCOPE,
    LINK,
    LOGIN,
    LOGOUT,
    LOGS,
    MCP,
    METRICS,
    OPEN,
    ORG_BUILD_ORDER,
    ORG_LEAVE,
    ORG_LS,
    ORG_NEW,
    ORG_RM,
    ORG_USE,
    PERMISSIONS,
    PLAN,
    PERMISSIONS_CHECK,
    PREVIEW_CLOSE,
    PREVIEW_DEPLOY,
    PREVIEW_LS,
    PREVIEW_OFF,
    PREVIEW_ON,
    PRIVATE_ACCESS,
    PRIVATE_ACCESS_OFF,
    PRIVATE_ACCESS_ON,
    PROJECT_LS,
    PROJECT_NEW,
    PROJECT_RENAME,
    PROJECT_RESTORE,
    PROJECT_RM,
    PS,
    RECOVER,
    RECOVERY_ROTATE,
    REGION_LS,
    REGION_RENAME,
    SCHEMA,
    SERVER_ADD,
    SERVER_BUILD_CACHE_CLEAR,
    SERVER_CLEAN,
    SERVER_DRAIN,
    SERVER_FORGET,
    SERVER_JOINS,
    SERVER_LOGS,
    SERVER_LS,
    SERVER_RM,
    SERVER_SET,
    SERVER_SHOW,
    SERVER_UPGRADE,
    SERVER_UPGRADE_POLICY_SET,
    SERVER_VOLUMES,
    SERVICE_ADD,
    SERVICE_INSPECT,
    SERVICE_LS,
    SERVICE_MOVE,
    SERVICE_PORT_FORWARD,
    SERVICE_RENAME,
    SERVICE_RESTART,
    SERVICE_RM,
    SERVICE_START,
    SERVICE_STOP,
    SET,
    STATUS,
    TEMPLATE_INSTALL,
    TEMPLATE_LS,
    TEMPLATE_SHOW,
    TRASH_RM,
    UNSET,
    UP,
    UPDATE,
    VOLUME_ADD,
    VOLUME_INSPECT,
    VOLUME_LS,
    VOLUME_MIRROR,
    VOLUME_MIRROR_LS,
    VOLUME_MIRROR_RM,
    VOLUME_RENAME,
    VOLUME_RESTORE,
    VOLUME_RM,
    VOLUME_ROLLBACK,
    VOLUME_SET,
    VOLUME_SNAPSHOT,
    VOLUME_SNAPSHOTS,
    VOLUME_TRASH_EMPTY,
    VOLUME_TRASH_LS,
    VOLUME_TRASH_RESTORE,
];

const GROUPS: &[Group] = &[
    Group {
        path: "approval",
        command: deploy::approval_group,
    },
    Group {
        path: "backup",
        command: backup::group,
    },
    Group {
        path: "cloud",
        command: cloud::group,
    },
    Group {
        path: "cluster",
        command: cluster::group,
    },
    Group {
        path: "config",
        command: config_item::group,
    },
    #[cfg(feature = "verify-faults")]
    Group {
        path: "debug",
        command: debug::group,
    },
    Group {
        path: "deployment",
        command: deploy::deployment_group,
    },
    Group {
        path: "device",
        command: device::group,
    },
    Group {
        path: "domain",
        command: domain::group,
    },
    Group {
        path: "env",
        command: env::group,
    },
    Group {
        path: "github",
        command: github::group,
    },
    Group {
        path: "github rule",
        command: github_rule::group,
    },
    Group {
        path: "key",
        command: key::group,
    },
    Group {
        path: "org",
        command: account::org_group,
    },
    Group {
        path: "preview",
        command: preview::group,
    },
    Group {
        path: "project",
        command: project::group,
    },
    Group {
        path: "recovery",
        command: recovery::group,
    },
    Group {
        path: "region",
        command: region::group,
    },
    Group {
        path: "server",
        command: server::group,
    },
    Group {
        path: "server upgrade-policy",
        command: server::upgrade_policy::group,
    },
    Group {
        path: "service",
        command: service::group,
    },
    Group {
        path: "template",
        command: template::group,
    },
    Group {
        path: "trash",
        command: trash::group,
    },
    Group {
        path: "volume",
        command: volume::group,
    },
    Group {
        path: "volume trash",
        command: volume::trash::group,
    },
];

pub(crate) fn find(path: &str) -> Option<&'static Verb> {
    VERBS.iter().find(|verb| verb.path == path)
}

/// `root` with every group, then every verb, each under its parent.
pub(crate) fn tree(root: Command) -> Command {
    let groups = GROUPS
        .iter()
        .map(|group| (group.path, group.command, Vec::new(), None, Json::Result));
    let verbs = VERBS.iter().map(|verb| {
        (
            verb.path,
            verb.command,
            verb.marked_flags(),
            verb.help(),
            verb.json,
        )
    });
    groups
        .chain(verbs)
        .fold(root, |root, (path, command, flags, help, json)| {
            insert(root, path, path, command, &flags, help, json)
        })
}

impl Verb {
    /// What `--help` adds after the flags: the permission it needs and its docs page.
    fn help(&self) -> Option<String> {
        let needs = self.needs.map(|permission| format!("Needs {permission}"));
        let docs = self.docs.map(|page| format!("Docs: ployz docs {page}"));
        let lines = needs.into_iter().chain(docs).collect::<Vec<_>>();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    fn marked_flags(&self) -> Vec<&'static str> {
        let wait = match self.keeps_running {
            KeepsRunning::With(flag) => Some(flag),
            KeepsRunning::Never | KeepsRunning::Always => None,
        };
        self.stdin
            .iter()
            .map(|(flag, _)| *flag)
            .chain(wait)
            .collect()
    }
}

fn insert(
    parent: Command,
    path: &'static str,
    rest: &'static str,
    command: fn(Command) -> Command,
    flags: &[&'static str],
    added: Option<String>,
    json: Json,
) -> Command {
    match rest.split_once(' ') {
        None => {
            let mut leaf = command(Command::new(rest));
            if json == Json::Refused {
                // The global `--json` stays parsed, so `dispatch` still refuses it.
                leaf = leaf.arg(crate::cli::switch("json", None).global(true).hide(true));
            }
            if let Some(added) = added {
                let help = match leaf.get_after_help() {
                    Some(help) => format!("{help}\n\n{added}"),
                    None => added,
                };
                leaf = leaf.after_help(help);
            }
            for flag in flags {
                assert!(
                    leaf.get_arguments()
                        .any(|arg| arg.get_long() == flag.strip_prefix("--")),
                    "`{path}` marks `{flag}`, which it does not take"
                );
            }
            parent.subcommand(leaf)
        }
        Some((head, rest)) => {
            assert!(
                parent.find_subcommand(head).is_some(),
                "`{path}` needs its parent `{head}` listed first"
            );
            parent.mut_subcommand(head, |child| {
                insert(child, path, rest, command, flags, added, json)
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use ployz_agent_tools::docs::{self, Lookup};
    use ployz_store::{Claim, Command};

    use super::*;
    use ployz_agent_tools::ToolId;

    #[test]
    fn help_leaves_out_json_where_the_command_refuses_it() {
        let mut tree = crate::cli::compiled();
        tree.build();
        let exec = tree.find_subcommand_mut("exec").unwrap();
        assert!(!exec.render_help().to_string().contains("--json"));
        let ps = tree.find_subcommand_mut("ps").unwrap();
        assert!(ps.render_help().to_string().contains("--json"));
        let matches = crate::cli::compiled()
            .try_get_matches_from(["ployz", "exec", "web", "--json", "--", "true"])
            .unwrap();
        assert!(matches.get_flag("json"));
    }

    fn names(content: &str, path: &str) -> bool {
        let call = format!("ployz {path}");
        content.match_indices(&call).any(|(at, _)| {
            let rest = &content[at + call.len()..];
            let word = rest.strip_prefix(' ').map_or("", |rest| {
                rest.split(|next: char| !(next.is_ascii_alphanumeric() || next == '-'))
                    .next()
                    .unwrap_or("")
            });
            !rest.starts_with(|next: char| next.is_ascii_alphanumeric() || next == '-')
                && !VERBS
                    .iter()
                    .any(|verb| verb.path == format!("{path} {word}"))
        })
    }

    fn content(page: &str) -> String {
        match docs::lookup(page) {
            Lookup::Page(page) => page.content,
            Lookup::Search(_) | Lookup::Missing { .. } => panic!("`{page}` is not a docs page"),
        }
    }

    #[test]
    fn each_docs_page_is_served_and_names_its_verb() {
        for verb in VERBS {
            let Some(page) = verb.docs else { continue };
            assert!(
                docs::pages().any(|served| served == page),
                "`{}` points at `{page}`, which `ployz docs` does not serve",
                verb.path
            );
            assert!(
                names(&content(page), verb.path),
                "`{page}` never shows `ployz {}`; update the page or the verb's docs",
                verb.path
            );
        }
    }

    #[test]
    fn a_verb_the_docs_show_names_its_page() {
        for page in docs::pages().filter(|page| !page.starts_with("reference/")) {
            let content = content(page);
            for verb in VERBS.iter().filter(|verb| verb.docs.is_none()) {
                assert!(
                    !names(&content, verb.path),
                    "`{page}` shows `ployz {}`; give that verb `.docs(..)`",
                    verb.path
                );
            }
        }
    }

    const UNDOCUMENTED: &[&str] = &[
        "cloud reset",
        "ctx ls",
        "ctx rm",
        "deployment cancel",
        "deployment start",
        "domain rm",
        "github connect",
        "org ls",
        "project rename",
        "server logs",
        "service inspect",
        "volume rename",
    ];

    #[test]
    fn a_verb_a_user_can_see_has_a_docs_page() {
        for verb in VERBS {
            let shown = verb.surface != Surface::Internal
                && !(verb.command)(clap::Command::new(verb.path)).is_hide_set();
            let listed = UNDOCUMENTED.contains(&verb.path);
            assert!(
                !shown || verb.docs.is_some() != listed,
                "`ployz {}`: give it `.docs(..)` and leave it off UNDOCUMENTED, which only shrinks",
                verb.path
            );
        }
    }

    fn unknown_flags(root: &clap::Command, page: &str, content: &str, unknown: &mut Vec<String>) {
        let code = regex::Regex::new(r"(?s)```.*?```|`[^`\n]+`").unwrap();
        let call = regex::Regex::new(
            r"(?:^[\s>$]*|[|;&(]\s*|sudo\s+|[A-Z_]+=\S+\s+)ployz((?: +[^\s|;&#>]+)+)",
        )
        .unwrap();
        let snippets = code
            .find_iter(content)
            .flat_map(|span| span.as_str().trim_matches('`').lines());
        for snippet in snippets {
            for found in call.captures_iter(snippet) {
                let mut command = root;
                let mut descending = true;
                for word in found[1].split_whitespace().take_while(|word| *word != "--") {
                    let Some(flag) = word.strip_prefix("--") else {
                        let child = descending.then(|| command.find_subcommand(word)).flatten();
                        descending = child.is_some();
                        command = child.unwrap_or(command);
                        continue;
                    };
                    let name = flag
                        .split('=')
                        .next()
                        .unwrap_or_default()
                        .trim_end_matches([',', '.', ')', ':']);
                    let named = name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
                    if name.is_empty() || !named {
                        continue;
                    }
                    let takes = command.get_arguments().any(|arg| {
                        arg.get_long() == Some(name)
                            || arg
                                .get_all_aliases()
                                .is_some_and(|aliases| aliases.contains(&name))
                    });
                    if !takes {
                        unknown.push(format!(
                            "{page}: `{}` takes no `--{name}`: {snippet}",
                            command.get_bin_name().unwrap_or(command.get_name())
                        ));
                    }
                }
            }
        }
    }

    #[test]
    fn every_flag_the_docs_pass_a_command_is_one_it_takes() {
        let published = crate::published::Published::parse(include_bytes!(
            "../../tests/fixtures/published-manifest.json"
        ))
        .unwrap();
        let mut root = crate::published::attach(crate::cli::compiled(), &published);
        root.build();
        let mut unknown = Vec::new();
        for page in docs::pages() {
            unknown_flags(&root, page, &content(page), &mut unknown);
        }
        assert_eq!(unknown, Vec::<String>::new());
    }

    #[test]
    fn help_names_the_permission_a_verb_needs() {
        let root = tree(clap::Command::new("ployz"));
        let deploy = root.find_subcommand("deploy").unwrap();
        let help = deploy.get_after_help().unwrap().to_string();
        assert!(help.contains("Needs changes:deploy"), "{help}");
        assert!(
            help.contains("Docs: ployz docs deploy/deployments.md"),
            "{help}"
        );
        let rm = root
            .find_subcommand("env")
            .unwrap()
            .find_subcommand("rm")
            .unwrap();
        let help = rm.get_after_help().unwrap().to_string();
        assert!(help.contains("Needs environment:delete"), "{help}");
        let rename = root
            .find_subcommand("project")
            .unwrap()
            .find_subcommand("rename")
            .unwrap();
        let help = rename.get_after_help().unwrap().to_string();
        assert!(help.contains("Needs project:edit"), "{help}");
    }

    fn claimed() -> impl Iterator<Item = (String, ToolId)> {
        Command::claims().flat_map(|(name, claim)| {
            let tools: &[&str] = match claim {
                Claim::Tools(tools) => tools,
                Claim::None(_) => &[],
            };
            tools.iter().map(move |tool| {
                let id = ToolId::ALL
                    .iter()
                    .find(|id| id.name() == *tool)
                    .unwrap_or_else(|| panic!("`{name}` claims `{tool}`, which is no tool"));
                (name.clone(), *id)
            })
        })
    }

    #[test]
    fn every_command_in_the_commands_table_claims_tools_or_says_why_not() {
        for (name, claim) in Command::claims() {
            if let Claim::None(reason) = claim {
                assert!(
                    !reason.trim().is_empty(),
                    "`{name}` claims no tool and gives no reason"
                );
            }
        }
    }

    #[test]
    fn no_command_claims_a_read_only_tool() {
        for (name, tool) in claimed() {
            assert!(
                !tool.read_only(),
                "`{name}` claims `{}`, which is read-only",
                tool.name()
            );
        }
    }
}
