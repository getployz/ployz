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
type Configure = fn(Command) -> Command;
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
    command: Configure,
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
        command: Configure,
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

    const fn cloud(path: &'static str, approval: Approval, command: Configure, run: Run) -> Self {
        Self::new(path, Surface::Cloud, approval, command, run)
    }

    const fn local(path: &'static str, approval: Approval, command: Configure, run: Run) -> Self {
        Self::new(path, Surface::Local, approval, command, run)
    }

    const fn internal(
        path: &'static str,
        approval: Approval,
        command: Configure,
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

const PREVIEWS_DOCS: &str = "environments/preview-environments.md";

pub(super) const SERVER_ADD: Verb = Verb::cloud(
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

const VERBS: &[Verb] = &[
    Verb::cloud(
        "apply",
        Depends,
        project_file::apply_command,
        Run::Result(project_file::apply),
    )
    .docs("cli/ployz-ts.md"),
    Verb::cloud(
        "approval approve",
        Depends,
        approval::approve_command,
        Run::Result(approval::approve),
    )
    .docs("account/organizations.md")
    .needs(Permission::ApprovalsAnswer),
    Verb::cloud(
        "approval wait",
        Never,
        deploy::approval_wait_command,
        Run::Events(deploy::approval_wait),
    )
    .docs("cli/overview.md"),
    Verb::local(
        "backup add",
        Always,
        backup::add_command,
        Run::Result(backup::add),
    )
    .docs("services/backups.md")
    .stdin(&[("--credentials-stdin", Stdin::Only)]),
    Verb::local(
        "backup adopt",
        Always,
        backup::adopt_command,
        Run::Result(backup::adopt),
    )
    .docs("servers/recovery-code.md")
    .stdin(&[("--credentials-stdin", Stdin::Only)]),
    Verb::local(
        "backup list",
        Never,
        backup::list_command,
        Run::Result(backup::list),
    )
    .docs("services/backups.md"),
    Verb::cloud(
        "backup now",
        Never,
        volume::backup::now_command,
        Run::Result(volume::backup::now),
    )
    .docs("services/backups.md"),
    Verb::internal("build", Never, build::command, Run::Raw(build::build)).refuses_json(),
    Verb::cloud(
        "cloud reset",
        Always,
        cloud::reset_command,
        Run::Result(cloud::reset),
    ),
    Verb::cloud(
        "cluster name",
        Depends,
        cluster::name_command,
        Run::Result(cluster::name),
    )
    .docs("services/private-networking.md"),
    Verb::local(
        "completion",
        Never,
        crate::cli::completion,
        Run::Raw(completion),
    )
    .refuses_json()
    .docs("cli/overview.md"),
    Verb::cloud(
        "config add",
        Never,
        config_item::create_command,
        Run::Result(config_item::create),
    ),
    Verb::cloud(
        "config inspect",
        Never,
        config_item::inspect_command,
        Run::Result(config_item::inspect),
    ),
    Verb::cloud(
        "config ls",
        Never,
        config_item::list_command,
        Run::Result(config_item::list),
    ),
    Verb::cloud(
        "config mount",
        Never,
        config_item::mount_command,
        Run::Result(config_item::mount),
    ),
    Verb::cloud(
        "config put",
        Never,
        config_item::put_command,
        Run::Result(config_item::put),
    )
    .stdin(&[("--from", Stdin::IfAbsent)])
    .docs("services/configs.md"),
    Verb::cloud(
        "config rename",
        Never,
        config_item::rename_command,
        Run::Result(config_item::rename),
    ),
    Verb::cloud(
        "config rm",
        Never,
        config_item::delete_command,
        Run::Result(config_item::delete),
    ),
    Verb::cloud(
        "config rm-file",
        Never,
        config_item::remove_file_command,
        Run::Result(config_item::remove_file),
    ),
    Verb::cloud(
        "config unmount",
        Never,
        config_item::unmount_command,
        Run::Result(config_item::unmount),
    ),
    Verb::local("ctx", Never, context::command, Run::Result(link::show)).docs("cli/overview.md"),
    Verb::local(
        "ctx ls",
        Never,
        context::list_command,
        Run::Result(context::list),
    ),
    Verb::local(
        "ctx rm",
        Never,
        context::remove_command,
        Run::Result(context::remove),
    ),
    Verb::local(
        "ctx use",
        Never,
        context::select_command,
        Run::Result(context::select),
    )
    .docs("cli/overview.md"),
    #[cfg(feature = "verify-faults")]
    Verb::internal(
        "debug local-rpc",
        Never,
        debug::local_rpc_command,
        Run::Result(debug::local_rpc),
    ),
    #[cfg(feature = "verify-faults")]
    Verb::internal(
        "debug runtime-rows",
        Never,
        debug::runtime_rows_command,
        Run::Lines(debug::runtime_rows),
    ),
    #[cfg(feature = "verify-faults")]
    Verb::internal(
        "debug volume-rpc",
        Never,
        debug::volume_rpc_command,
        Run::Result(debug::volume_rpc),
    ),
    Verb::cloud(
        "deploy",
        Depends,
        deploy::deploy_command,
        Run::Events(deploy::deploy),
    )
    .docs("deploy/deployments.md")
    .needs(Permission::ChangesDeploy),
    Verb::cloud(
        "deployment cancel",
        Never,
        deploy::cancel_command,
        Run::Result(deploy::cancel),
    )
    .needs(Permission::ChangesDeploy),
    Verb::cloud(
        "deployment follow",
        Never,
        deploy::follow_command,
        Run::Events(deploy::resume_follow),
    )
    .docs("cli/overview.md"),
    Verb::cloud(
        "deployment ls",
        Never,
        deploy::ls_command,
        Run::Result(deploy::ls),
    )
    .docs("cli/overview.md"),
    Verb::cloud(
        "deployment redeploy",
        Depends,
        deploy::redeploy_command,
        Run::Events(deploy::redeploy),
    )
    .docs("cli/overview.md")
    .needs(Permission::ChangesDeploy),
    Verb::cloud(
        "deployment show",
        Never,
        deploy::show_command,
        Run::Result(deploy::show),
    )
    .docs("troubleshooting/deployments.md"),
    Verb::cloud(
        "deployment start",
        Never,
        deploy::start_command,
        Run::Events(deploy::start),
    )
    .needs(Permission::ChangesDeploy),
    Verb::local(
        "device approve",
        Always,
        device::approve_command,
        Run::Result(device::approve),
    )
    .docs("servers/manage-servers.md"),
    Verb::local(
        "device ls",
        Never,
        device::list_command,
        Run::Result(device::list),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "device pin",
        Never,
        device::pin_command,
        Run::Result(device::pin),
    )
    .docs("servers/manage-servers.md"),
    Verb::local(
        "device rm",
        Always,
        device::remove_command,
        Run::Result(device::remove),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "diff",
        Never,
        review::diff_command,
        Run::Result(review::diff),
    )
    .docs("services/settings.md"),
    Verb::cloud(
        "discard",
        Never,
        review::discard_command,
        Run::Result(review::discard),
    )
    .docs("services/settings.md"),
    Verb::local("docs", Never, docs::command, Run::Result(docs::run)).docs("cli/overview.md"),
    Verb::cloud(
        "domain add",
        Never,
        domain::add_command,
        Run::Result(domain::add),
    )
    .docs("services/domains.md"),
    Verb::cloud(
        "domain check",
        Never,
        domain::check_command,
        Run::Result(domain::check),
    )
    .docs("services/domains.md"),
    Verb::cloud(
        "domain ls",
        Never,
        domain::list_command,
        Run::Result(domain::list),
    )
    .docs("services/domains.md"),
    Verb::cloud(
        "domain rm",
        Never,
        domain::remove_command,
        Run::Result(domain::remove),
    ),
    Verb::cloud(
        "domain set",
        Never,
        domain::set_command,
        Run::Result(domain::set),
    )
    .docs("services/domains.md"),
    Verb::cloud("env asks", Never, env::asks_command, Run::Result(env::asks))
        .docs("environments/environments.md")
        .needs(Permission::EnvironmentsApprovals),
    Verb::cloud(
        "env default",
        Never,
        env::default_command,
        Run::Result(env::default),
    )
    .needs(Permission::ProjectEdit)
    .docs("cli/overview.md"),
    Verb::cloud("env ls", Never, env::ls_command, Run::Result(env::ls)).docs("cli/overview.md"),
    Verb::cloud("env new", Never, env::new_command, Run::Result(env::new))
        .needs(Permission::EnvironmentCreate)
        .docs("environments/environments.md"),
    Verb::cloud("env pr", Depends, env::pr_command, Run::Result(env::pr::pr))
        .needs(Permission::ProjectEdit)
        .docs(PREVIEWS_DOCS),
    Verb::cloud(
        "env region",
        Never,
        env::region_command,
        Run::Result(env::region),
    )
    .docs("services/regions.md"),
    Verb::cloud(
        "env restore",
        Never,
        env::restore_command,
        Run::Result(env::restore),
    )
    .docs("environments/environments.md")
    .needs(Permission::ChangesDeploy),
    Verb::cloud("env rm", Always, env::rm_command, Run::Events(env::rm))
        .docs("cli/overview.md")
        .needs(Permission::EnvironmentDelete),
    Verb::cloud(
        "env shutdown",
        Always,
        env::shutdown_command,
        Run::Events(env::pr::shutdown),
    )
    .docs("account/organizations.md"),
    Verb::cloud(
        "env sync",
        Depends,
        env::sync_command,
        Run::Result(env::sync::sync),
    )
    .stdin(&[("--value", Stdin::Only)])
    .docs("environments/environments.md"),
    Verb::cloud(
        "events",
        Never,
        events::command,
        Run::Result(events::events),
    )
    .docs("observe/activity.md"),
    Verb::cloud(
        "exec",
        Always,
        operator::exec_command,
        Run::Raw(operator::exec),
    )
    .refuses_json()
    .docs("services/databases.md"),
    Verb::cloud(
        "explain",
        Never,
        catalog::explain_command,
        Run::Result(catalog::explain),
    )
    .docs("services/settings.md"),
    Verb::cloud("get", Never, config::get_command, Run::Result(config::get))
        .docs("services/settings.md"),
    Verb::cloud(
        "github cat",
        Never,
        github::cat_command,
        Run::Result(github::cat),
    )
    .docs("deploy/github.md"),
    Verb::cloud(
        "github connect",
        Never,
        github::connect_command,
        Run::Result(github::connect),
    )
    .keeps_running(KeepsRunning::With("--wait")),
    Verb::cloud(
        "github disconnect",
        Always,
        github::disconnect_command,
        Run::Result(github::disconnect),
    )
    .docs("deploy/github.md"),
    Verb::cloud(
        "github ls",
        Never,
        github::list_command,
        Run::Result(github::list),
    )
    .docs("deploy/github.md"),
    Verb::internal(
        "github rule approve",
        Never,
        github_rule::approve_command,
        Run::Result(github_rule::approve),
    )
    .docs("deploy/github.md"),
    Verb::cloud(
        "github rule end",
        Never,
        github_rule::end_command,
        Run::Result(github_rule::end),
    )
    .docs("deploy/github.md"),
    Verb::cloud(
        "github rule ls",
        Never,
        github_rule::ls_command,
        Run::Result(github_rule::ls),
    )
    .docs("deploy/github.md"),
    Verb::cloud(
        "github tree",
        Never,
        github::tree_command,
        Run::Result(github::tree),
    )
    .docs("deploy/github.md"),
    Verb::cloud(
        "github workflow",
        Never,
        github::workflow_command,
        Run::Result(github::workflow),
    )
    .docs("builds/where-builds-run.md"),
    Verb::cloud(
        "history",
        Never,
        review::history_command,
        Run::Result(review::history),
    )
    .docs("cli/overview.md"),
    Verb::cloud(
        "history restore",
        Never,
        review::restore_command,
        Run::Result(review::history),
    )
    .docs("cli/overview.md"),
    Verb::cloud(
        "ingress",
        Never,
        ingress::show_command,
        Run::Result(ingress::show),
    )
    .docs("services/cloudflare-tunnel.md"),
    Verb::cloud(
        "ingress use",
        Never,
        ingress::use_command,
        Run::Result(ingress::use_doors_on),
    )
    .stdin(&[
        ("--token-stdin", Stdin::Only),
        ("--cloudflare-token-stdin", Stdin::Only),
    ])
    .docs("services/cloudflare-tunnel.md"),
    Verb::cloud(
        "init",
        Never,
        project_init::init_command,
        Run::Result(project_init::init),
    )
    .docs("cli/ployz-ts.md"),
    Verb::cloud(
        "history undo",
        Never,
        review::undo_command,
        Run::Result(review::history),
    )
    .docs("cli/overview.md"),
    Verb::local("key add", Always, key::add_command, Run::Result(key::add))
        .docs("servers/manage-servers.md"),
    Verb::local("key ls", Never, key::list_command, Run::Result(key::list))
        .docs("servers/manage-servers.md"),
    Verb::local(
        "key rm",
        Always,
        key::remove_command,
        Run::Result(key::remove),
    )
    .docs("servers/manage-servers.md"),
    Verb::local(
        "key rotate",
        Always,
        key::rotate_command,
        Run::Events(key::rotate),
    )
    .docs("servers/manage-servers.md"),
    Verb::local(
        "key scope",
        Always,
        key::scope_command,
        Run::Result(key::scope),
    )
    .docs("servers/manage-servers.md"),
    Verb::local("link", Never, link::link_command, Run::Result(link::link)).docs("cli/overview.md"),
    Verb::local(
        "login",
        Never,
        login::login_command,
        Run::Events(login::login),
    )
    .docs("account/security.md"),
    Verb::local(
        "logout",
        Never,
        login::logout_command,
        Run::Result(login::logout),
    )
    .docs("account/security.md"),
    Verb::cloud(
        "logs",
        Never,
        operator::logs_command,
        Run::Lines(operator::logs),
    )
    .keeps_running(KeepsRunning::With("--follow"))
    .docs("observe/logs.md"),
    Verb::local("mcp", Never, mcp::command, Run::Raw(mcp::serve))
        .refuses_json()
        .docs("cli/overview.md"),
    Verb::cloud(
        "metrics",
        Never,
        metrics::command,
        Run::Result(metrics::metrics),
    )
    .docs("observe/metrics.md"),
    Verb::cloud("open", Never, open::command, Run::Result(open::open)).docs("services/domains.md"),
    Verb::cloud(
        "org build-order",
        Depends,
        account::org_build_order_command,
        Run::Result(account::org_build_order),
    )
    .needs(Permission::OrgSettings)
    .docs("builds/where-builds-run.md"),
    Verb::cloud(
        "org leave",
        Always,
        account::org_leave_command,
        Run::Result(account::org_leave),
    )
    .docs("cli/overview.md"),
    Verb::cloud(
        "org ls",
        Never,
        account::org_list_command,
        Run::Result(account::org_list),
    ),
    Verb::cloud(
        "org new",
        Never,
        account::org_new_command,
        Run::Result(account::org_new),
    )
    .docs("account/organizations.md"),
    Verb::cloud(
        "org rm",
        Always,
        account::org_remove_command,
        Run::Result(account::org_remove),
    )
    .docs("account/organizations.md"),
    Verb::cloud(
        "org use",
        Never,
        account::org_use_command,
        Run::Result(account::org_use),
    )
    .docs("cli/overview.md"),
    Verb::cloud(
        "permissions",
        Never,
        permissions::show_command,
        Run::Result(permissions::show),
    )
    .docs("account/permissions.md"),
    Verb::cloud(
        "plan",
        Never,
        project_file::plan_command,
        Run::Result(project_file::plan),
    )
    .docs("cli/ployz-ts.md"),
    Verb::cloud(
        "permissions check",
        Never,
        permissions::check_command,
        Run::Result(permissions::check),
    )
    .docs("account/permissions.md"),
    Verb::cloud(
        "preview close",
        Always,
        preview::close_command,
        Run::Result(preview::close),
    )
    .needs(Permission::ChangesDeploy)
    .docs(PREVIEWS_DOCS),
    Verb::cloud(
        "preview deploy",
        Never,
        preview::deploy_command,
        Run::Result(preview::deploy),
    )
    .needs(Permission::ChangesDeploy)
    .docs(PREVIEWS_DOCS),
    Verb::cloud(
        "preview ls",
        Never,
        preview::ls_command,
        Run::Result(preview::ls),
    )
    .docs(PREVIEWS_DOCS),
    Verb::cloud(
        "preview off",
        Always,
        preview::off_command,
        Run::Result(preview::off),
    )
    .needs(Permission::ProjectEdit)
    .docs(PREVIEWS_DOCS),
    Verb::cloud(
        "preview on",
        Always,
        preview::on_command,
        Run::Result(preview::on),
    )
    .needs(Permission::ProjectEdit)
    .docs(PREVIEWS_DOCS),
    Verb::cloud(
        "private-access",
        Never,
        private_access::show_command,
        Run::Result(private_access::show),
    )
    .docs("services/private-networking.md"),
    Verb::cloud(
        "private-access off",
        Never,
        private_access::off_command,
        Run::Result(private_access::off),
    )
    .docs("services/private-networking.md"),
    Verb::cloud(
        "private-access on",
        Never,
        private_access::on_command,
        Run::Result(private_access::on),
    )
    .stdin(&[("--auth-key-stdin", Stdin::Only)])
    .docs("services/private-networking.md"),
    Verb::cloud(
        "project ls",
        Never,
        project::ls_command,
        Run::Result(project::ls),
    )
    .docs("cli/overview.md"),
    Verb::cloud(
        "project new",
        Never,
        project::new_command,
        Run::Result(project::new),
    )
    .needs(Permission::ProjectCreate)
    .docs("account/try-without-an-account.md"),
    Verb::cloud(
        "project rename",
        Never,
        project::rename_command,
        Run::Result(project::rename),
    )
    .needs(Permission::ProjectEdit),
    Verb::cloud(
        "project restore",
        Never,
        project::restore_command,
        Run::Result(project::restore),
    )
    .docs("environments/environments.md")
    .needs(Permission::ChangesDeploy),
    Verb::cloud(
        "project rm",
        Always,
        project::rm_command,
        Run::Events(project::rm),
    )
    .docs("cli/overview.md")
    .needs(Permission::ProjectDelete),
    Verb::cloud(
        "ps",
        Never,
        operator::ps_command,
        Run::Result(service::processes),
    )
    .docs("troubleshooting/deployments.md"),
    Verb::local(
        "recover",
        Never,
        recovery::recover_command,
        Run::Result(recovery::recover),
    )
    .stdin(&[("--code-stdin", Stdin::Only)])
    .docs("servers/recovery-code.md"),
    Verb::cloud(
        "recovery rotate",
        Always,
        recovery::rotate_command,
        Run::Result(recovery::rotate),
    )
    .docs("servers/recovery-code.md"),
    Verb::cloud(
        "region ls",
        Never,
        region::ls_command,
        Run::Result(region::ls),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "region rename",
        Never,
        region::rename_command,
        Run::Result(region::rename),
    )
    .needs(Permission::ServersOperate)
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "schema",
        Never,
        catalog::schema_command,
        Run::Result(catalog::schema),
    )
    .docs("cli/overview.md"),
    SERVER_ADD,
    Verb::local(
        "server build-cache-clear",
        Never,
        server::clear_build_cache_command,
        Run::Result(server::clear_build_cache),
    )
    .docs("builds/build-resources-and-cache.md"),
    Verb::cloud(
        "server clean",
        Depends,
        server::clean::command,
        Run::Result(server::clean::clean),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "server drain",
        Depends,
        server::drain_command,
        Run::Result(server::drain::drain),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "server forget",
        Always,
        server::forget::command,
        Run::Result(server::forget::forget),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "server joins",
        Never,
        server::joins::command,
        Run::Result(server::joins::joins),
    )
    .docs("servers/add-a-server.md")
    .needs(Permission::ServersAdd),
    Verb::cloud(
        "server logs",
        Never,
        server::machine_logs_command,
        Run::Lines(operator::machine_logs),
    )
    .keeps_running(KeepsRunning::With("--follow")),
    Verb::cloud(
        "server ls",
        Never,
        server::list_command,
        Run::Result(server::list),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "server rm",
        Always,
        server::remove_command,
        Run::Result(server::remove),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "server set",
        Depends,
        server::set_command,
        Run::Result(server::set),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "server show",
        Never,
        server::show_command,
        Run::Result(server::show),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "server upgrade",
        Depends,
        server::upgrade_command,
        Run::Result(server::upgrade),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "server upgrade-policy set",
        Never,
        server::upgrade_policy::set_command,
        Run::Result(server::upgrade_policy::set),
    )
    .docs("servers/manage-servers.md"),
    Verb::cloud(
        "server volumes",
        Depends,
        server::volumes::command,
        Run::Result(server::volumes::volumes),
    )
    .docs("troubleshooting/servers.md"),
    Verb::cloud(
        "service add",
        Never,
        service::authored::add_command,
        Run::Result(service::authored::add),
    )
    .docs("account/try-without-an-account.md"),
    Verb::cloud(
        "service inspect",
        Never,
        service::authored::inspect_command,
        Run::Result(service::authored::inspect),
    ),
    Verb::cloud(
        "service ls",
        Never,
        service::authored::list_command,
        Run::Result(service::authored::list),
    )
    .docs("cli/overview.md"),
    Verb::cloud(
        "service move",
        Never,
        service::move_copy::move_command,
        Run::Result(service::move_copy::move_copy),
    )
    .docs("services/scaling.md"),
    Verb::cloud(
        "service port-forward",
        Never,
        service::port_forward_command,
        Run::Lines(operator::port_forward),
    )
    .keeps_running(KeepsRunning::Always)
    .docs("services/databases.md"),
    Verb::cloud(
        "service rename",
        Never,
        service::authored::rename_command,
        Run::Result(service::authored::rename),
    )
    .docs("services/services.md"),
    Verb::cloud(
        "service restart",
        Never,
        service::restart_command,
        Run::Result(service::restart),
    )
    .docs("services/services.md"),
    Verb::cloud(
        "service rm",
        Never,
        service::authored::remove_command,
        Run::Result(service::authored::remove),
    )
    .docs("services/services.md"),
    Verb::cloud(
        "service start",
        Never,
        service::start_command,
        Run::Result(service::start),
    )
    .docs("services/services.md"),
    Verb::cloud(
        "service stop",
        Never,
        service::stop_command,
        Run::Result(service::stop),
    )
    .docs("services/services.md"),
    Verb::cloud("set", Never, config::set_command, Run::Result(config::set))
        .stdin(&[
            ("--from-env-file", Stdin::OnDash),
            ("--patch", Stdin::OnDash),
            ("--secret", Stdin::Only),
        ])
        .docs("services/settings.md"),
    Verb::cloud(
        "status",
        Never,
        super::status::command,
        Run::Result(super::status::status),
    )
    .docs("cli/overview.md"),
    Verb::cloud(
        "template install",
        Never,
        template::install_command,
        Run::Result(template::install),
    )
    .docs("cli/templates.md")
    .stdin(&[("--file", Stdin::OnDash), ("--secret-file", Stdin::OnDash)]),
    Verb::local(
        "template ls",
        Never,
        template::list_command,
        Run::Result(template::list),
    )
    .docs("cli/templates.md"),
    Verb::local(
        "template show",
        Never,
        template::show_command,
        Run::Result(template::show),
    )
    .docs("cli/templates.md"),
    Verb::cloud(
        "trash rm",
        Always,
        trash::rm_command,
        Run::Result(trash::rm),
    )
    .docs("environments/environments.md")
    .needs(Permission::TrashDelete),
    Verb::cloud(
        "unset",
        Never,
        config::unset_command,
        Run::Result(config::unset),
    )
    .docs("services/variables.md"),
    Verb::cloud("up", Depends, up::command, Run::Events(up::up)),
    Verb::cloud(
        "volume add",
        Never,
        volume::add_command,
        Run::Result(volume::add),
    )
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume failover",
        Always,
        volume::failover::failover_command,
        Run::Result(volume::failover::failover),
    )
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume inspect",
        Never,
        volume::inspect_command,
        Run::Result(volume::inspect),
    )
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume leftovers",
        Never,
        volume::leftovers::list_command,
        Run::Result(volume::leftovers::list),
    )
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume leftovers rm",
        Always,
        volume::leftovers::remove_command,
        Run::Result(volume::leftovers::remove),
    )
    .keeps_running(KeepsRunning::With("--wait"))
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume ls",
        Never,
        volume::list_command,
        Run::Result(volume::list),
    )
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume mirror",
        Never,
        volume::run::mirror_command,
        Run::Result(volume::run::mirror),
    )
    .keeps_running(KeepsRunning::With("--wait"))
    .docs("services/mirror-a-volume.md"),
    Verb::cloud(
        "volume mirror ls",
        Never,
        volume::mirror::list_command,
        Run::Result(volume::mirror::list),
    )
    .docs("services/mirror-a-volume.md"),
    Verb::cloud(
        "volume mirror rm",
        Always,
        volume::run::remove_mirror_command,
        Run::Result(volume::run::remove_mirror),
    )
    .keeps_running(KeepsRunning::With("--wait"))
    .docs("services/mirror-a-volume.md"),
    Verb::cloud(
        "volume move",
        Depends,
        volume::run::move_command,
        Run::Result(volume::run::move_volume),
    )
    .keeps_running(KeepsRunning::With("--wait"))
    .docs("services/move-a-volume.md"),
    Verb::cloud(
        "volume release",
        Always,
        volume::run::release_command,
        Run::Result(volume::run::release),
    )
    .keeps_running(KeepsRunning::With("--wait"))
    .docs("services/move-a-volume.md"),
    Verb::cloud(
        "volume rename",
        Never,
        volume::rename_command,
        Run::Result(volume::rename),
    ),
    Verb::cloud(
        "volume restore",
        Always,
        volume::run::restore_command,
        Run::Result(volume::run::restore),
    )
    .keeps_running(KeepsRunning::With("--wait"))
    .docs("services/restore-a-volume.md"),
    Verb::cloud(
        "volume retire",
        Always,
        volume::failover::retire_command,
        Run::Result(volume::failover::retire),
    )
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume rm",
        Never,
        volume::remove_command,
        Run::Result(volume::remove),
    )
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume rollback",
        Always,
        volume::snapshot::rollback_command,
        Run::Result(volume::snapshot::rollback),
    )
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume runs",
        Never,
        volume::run::runs_command,
        Run::Result(volume::run::runs),
    )
    .docs("services/move-a-volume.md"),
    Verb::cloud(
        "volume set",
        Depends,
        volume::set_command,
        Run::Result(volume::set),
    )
    .keeps_running(KeepsRunning::With("--wait"))
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume snapshot",
        Never,
        volume::snapshot::command,
        Run::Result(volume::snapshot::run),
    )
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume snapshots",
        Never,
        volume::snapshot::list_command,
        Run::Result(volume::snapshot::list),
    )
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume start-anyway",
        Always,
        volume::failover::start_anyway_command,
        Run::Result(volume::failover::start_anyway),
    )
    .docs("services/volumes.md"),
    Verb::cloud(
        "volume sync",
        Never,
        volume::run::sync_command,
        Run::Result(volume::run::sync),
    )
    .keeps_running(KeepsRunning::With("--wait"))
    .docs("services/mirror-a-volume.md"),
    Verb::local(
        "volume trash empty",
        Always,
        volume::trash::empty_command,
        Run::Result(volume::trash::empty),
    )
    .docs("services/volumes.md"),
    Verb::local(
        "volume trash ls",
        Never,
        volume::trash::list_command,
        Run::Result(volume::trash::list),
    )
    .docs("services/volumes.md"),
    Verb::local(
        "volume trash restore",
        Always,
        volume::trash::restore_command,
        Run::Result(volume::trash::restore),
    )
    .docs("services/volumes.md"),
];

const GROUPS: &[(&str, Configure)] = &[
    ("approval", deploy::approval_group),
    ("backup", backup::group),
    ("cloud", cloud::group),
    ("cluster", cluster::group),
    ("config", config_item::group),
    #[cfg(feature = "verify-faults")]
    ("debug", debug::group),
    ("deployment", deploy::deployment_group),
    ("device", device::group),
    ("domain", domain::group),
    ("env", env::group),
    ("github", github::group),
    ("github rule", github_rule::group),
    ("key", key::group),
    ("org", account::org_group),
    ("preview", preview::group),
    ("project", project::group),
    ("recovery", recovery::group),
    ("region", region::group),
    ("server", server::group),
    ("server upgrade-policy", server::upgrade_policy::group),
    ("service", service::group),
    ("template", template::group),
    ("trash", trash::group),
    ("volume", volume::group),
    ("volume trash", volume::trash::group),
];

pub(crate) fn find(path: &str) -> Option<&'static Verb> {
    VERBS.iter().find(|verb| verb.path == path)
}

pub(crate) fn tree(mut root: Command) -> Command {
    for &(path, configure) in GROUPS {
        root = insert(root, path, configure);
    }
    for verb in VERBS {
        root = insert(root, verb.path, |leaf| verb.configure(leaf));
    }
    root
}

fn insert(
    parent: Command,
    path: &'static str,
    configure: impl FnOnce(Command) -> Command,
) -> Command {
    let Some((head, rest)) = path.split_once(' ') else {
        return parent.subcommand(configure(Command::new(path)));
    };
    assert!(
        parent.find_subcommand(head).is_some(),
        "`{path}` needs its parent `{head}` listed first"
    );
    parent.mut_subcommand(head, |child| insert(child, rest, configure))
}

impl Verb {
    /// What `--help` adds after the flags: the permission it needs and its docs page.
    fn help(&self) -> Option<String> {
        let needs = self.needs.map(|permission| format!("Needs {permission}"));
        let docs = self.docs.map(|page| format!("Docs: ployz docs {page}"));
        let lines = needs.into_iter().chain(docs).collect::<Vec<_>>();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    fn marked_flags(&self) -> impl Iterator<Item = &'static str> {
        let wait = match self.keeps_running {
            KeepsRunning::With(flag) => Some(flag),
            KeepsRunning::Never | KeepsRunning::Always => None,
        };
        self.stdin.iter().map(|(flag, _)| *flag).chain(wait)
    }

    fn configure(&self, leaf: Command) -> Command {
        let mut leaf = (self.command)(leaf);
        if self.json == Json::Refused {
            // The global `--json` stays parsed, so `dispatch` still refuses it.
            leaf = leaf.arg(crate::cli::switch("json", None).global(true).hide(true));
        }
        if let Some(added) = self.help() {
            let help = match leaf.get_after_help() {
                Some(help) => format!("{help}\n\n{added}"),
                None => added,
            };
            leaf = leaf.after_help(help);
        }
        for flag in self.marked_flags() {
            assert!(
                leaf.get_arguments()
                    .any(|arg| arg.get_long() == flag.strip_prefix("--")),
                "`{}` marks `{flag}`, which it does not take",
                self.path
            );
        }
        leaf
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
        for page in docs::pages() {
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
