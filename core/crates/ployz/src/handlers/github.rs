use crate::cloud;
use crate::ui::Next;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use clap::{ArgMatches, Command};
use ployz_core::RpcErrorCode;
use ployz_store::{
    GithubFileBody, GithubFileQuery, GithubFileView, GithubTreeQuery, GithubTreeView,
    RepositoryName,
};
use reqwest::Method;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

use super::account::in_cloud;
use super::login::open_browser;
use super::{Error, leaf_matches};
use crate::cli::{positional, switch, value};
use crate::cloud::account::Credential;
use crate::cloud::login::LoginError;
use crate::ui::{Cell, Table, Tone};
use ployz_core::Hint;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_secs(3);

pub(super) fn group(command: Command) -> Command {
    command.about("Connect GitHub so Services can build your repositories")
}

pub(super) fn connect_command(command: Command) -> Command {
    command
                .about("Print the link that connects a GitHub account and wait until it is connected")
                .long_about("Print the link that connects a GitHub account to this Organization, and wait until it is connected. With --json, or for a coding agent, prints the link at once unless --wait is given. Public repositories need no connection.")
                .arg(switch("wait", None).help("Wait for the connection, also with --json"))
}

pub(super) fn list_command(command: Command) -> Command {
    command
                .about("List this Organization's GitHub accounts and repositories, one repository's branches, or a branch's commits")
                .arg(positional("repository", false).help("OWNER/REPO: list its branches"))
                .arg(
                    value("branch", None)
                        .requires("repository")
                        .help("List this branch's newest commits, to deploy one with ployz deploy SERVICE --at SHA"),
                )
}

pub(super) fn tree_command(command: Command) -> Command {
    command
        .about("List a repository's files")
        .arg(positional("repository", true).help("OWNER/REPO"))
        .arg(positional("path", false).help("Only files under this directory"))
        .arg(value("ref", None).help("Branch, tag or commit; the default branch if omitted"))
        .arg(
            value("match", None)
                .value_name("GLOB")
                .help("Only paths matching this glob, like **/Dockerfile or apps/*/package.json"),
        )
}

pub(super) fn cat_command(command: Command) -> Command {
    command
        .about("Print one file of a repository")
        .arg(positional("repository", true).help("OWNER/REPO"))
        .arg(positional("path", true).help("The file, like Dockerfile or web/package.json"))
        .arg(value("ref", None).help("Branch, tag or commit; the default branch if omitted"))
}

pub(super) fn workflow_command(command: Command) -> Command {
    command
        .about("Print the ployz-build.yml a repository needs for GitHub to build it")
        .after_help("Examples:\n  ployz github workflow acme/web\n  ployz github workflow acme/web > .github/workflows/ployz-build.yml")
        .arg(positional("repository", true).help("OWNER/REPO"))
}

pub(super) fn disconnect_command(command: Command) -> Command {
    command
        .about("Disconnect a GitHub account from this Organization; uninstall the App on GitHub")
        .arg(positional("account", true).help("GitHub login, from ployz github ls"))
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct Connection {
    connect_url: String,
    ready: bool,
    installations: Vec<Installation>,
    repositories: Vec<Repository>,
}

/// Cloud's `GET github/builds`: the workflow files Ployz offers, and whether each repository
/// it builds holds the one it needs on its default branch.
#[derive(Debug, Deserialize, Serialize)]
struct Builds {
    path: String,
    templates: BTreeMap<String, String>,
    repositories: Vec<BuildRepository>,
}

#[derive(Debug, Deserialize, Serialize)]
struct BuildRepository {
    repository: String,
    default_branch: Option<String>,
    workflow: Workflow,
    template: String,
    rule_branch: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Workflow {
    Ready,
    Outdated,
    SetupNeeded,
    NoPermission,
}

impl Workflow {
    fn cell(self) -> Cell {
        match self {
            Self::Ready => Cell::status("ready", Tone::Good),
            Self::Outdated => Cell::status("outdated", Tone::Change),
            Self::SetupNeeded => Cell::status("missing", Tone::Change),
            Self::NoPermission => Cell::status("no access", Tone::Bad),
        }
    }
}

/// `github ls` without a repository: the connection, and each built repository's workflow.
#[derive(Serialize)]
struct Listed<'a> {
    #[serde(flatten)]
    connection: &'a Connection,
    workflows: &'a [BuildRepository],
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct Installation {
    id: u64,
    account: String,
    account_type: String,
    repositories: u64,
    connected_by: Option<String>,
    connected_at: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct Repository {
    repository: String,
    private: bool,
    default_branch: String,
    installation: u64,
}

#[derive(Debug, Deserialize, Serialize)]
struct Branches {
    repository: String,
    access: String,
    default_branch: String,
    branches: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Commits {
    commits: Vec<Commit>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Commit {
    sha: String,
    message: String,
    author: Option<String>,
    committed_at: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Disconnected {
    disconnected: Disconnection,
    uninstall_url: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Disconnection {
    id: u64,
    account: String,
}

async fn connection(credential: &Credential) -> Result<Connection, LoginError> {
    cloud::account::call(credential, Method::GET, "github", None).await
}

async fn builds(credential: &Credential) -> Result<Builds, LoginError> {
    cloud::account::call(credential, Method::GET, "github/builds", None).await
}

pub(super) fn connect(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let wait =
        leaf_matches(root).get_flag("wait") || !(crate::ui::json() || crate::ui::unattended());
    let (before, after) = in_cloud(root, async |_, credential| {
        let before = connection(credential).await?;
        if !wait {
            return Ok((before, None));
        }
        crate::ui::note(format_args!("Connect GitHub: {}", before.connect_url));
        if crate::ui::interactive() {
            open_browser(&before.connect_url);
        }
        crate::ui::note_inline(format_args!("Waiting for GitHub... "));
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        while Instant::now() < deadline {
            tokio::time::sleep(POLL).await;
            let now = connection(credential).await?;
            if now.installations != before.installations || now.repositories != before.repositories
            {
                return Ok((before, Some(now)));
            }
        }
        Ok((before, None))
    })?;
    let Some(after) = after else {
        if wait {
            return Err(Error::detailed(
                RpcErrorCode::Unavailable,
                "No GitHub account connected yet",
                json!({ "url": before.connect_url }),
            )
            .hint(crate::cli::Rerun::again(root).switch("wait")));
        }
        let pending =
            json!({ "status": "pending", "url": before.connect_url, "connection": before });
        return out.json_only(&Next::new(
            &pending,
            Some("ployz github connect --wait".to_owned()),
        ));
    };
    crate::ui::note("done.");
    repositories(
        &Next::new(
            &after,
            Some("ployz service add NAME --repo OWNER/REPO".to_owned()),
        ),
        &after,
        &[],
        out,
    )
}

pub(super) fn list(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let Some(repository) = leaf_matches(root).get_one::<String>("repository") else {
        let (listed, builds) = in_cloud(root, async |_, credential| {
            let listed = connection(credential).await?;
            let builds = found(builds(credential).await)?;
            Ok((listed, builds))
        })?;
        let workflows = builds.map(|builds| builds.repositories).unwrap_or_default();
        let unbuilt: Vec<&str> = workflows
            .iter()
            .filter(|built| matches!(built.workflow, Workflow::SetupNeeded | Workflow::Outdated))
            .map(|built| built.repository.as_str())
            .collect();
        let next = if !listed.ready {
            Some("ployz github connect".to_owned())
        } else {
            unbuilt
                .first()
                .map(|repository| format!("ployz github workflow {repository}"))
        };
        let shown = Listed {
            connection: &listed,
            workflows: &workflows,
        };
        let followed = Next::new(&shown, next);
        let done = repositories(&followed, &listed, &workflows, out)?;
        if !unbuilt.is_empty() {
            crate::ui::note(format_args!(
                "GitHub skips builds of {} until it holds Ployz's current workflow.",
                unbuilt.join(", ")
            ));
        }
        followed.say();
        return Ok(done);
    };
    let repository = repository_name(repository)?;
    if let Some(branch) = leaf_matches(root).get_one::<String>("branch") {
        return commits(root, &repository, branch, out);
    }
    let branches: Branches =
        read_repository(root, "branches", &json!({ "repository": repository }))?;
    let mut table = Table::new(
        ["BRANCH", "DEFAULT"],
        format!("No branches in {} yet.", branches.repository),
    );
    for branch in &branches.branches {
        table.row([
            Cell::from(branch),
            if *branch == branches.default_branch {
                Cell::status("default", Tone::Good)
            } else {
                Cell::from("")
            },
        ]);
    }
    crate::ui::note(format_args!(
        "{} is {} to this Organization.",
        branches.repository, branches.access
    ));
    out.list(&branches, &table)
}

fn commits(
    root: &ArgMatches,
    repository: &RepositoryName,
    branch: &str,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let commits: Commits = read_repository(
        root,
        "commits",
        &json!({ "repository": repository, "branch": branch }),
    )?;
    let mut table = Table::new(
        ["COMMIT", "COMMITTED", "AUTHOR", "MESSAGE"],
        format!("No commits on {branch} in {repository}."),
    );
    let now = chrono::Utc::now();
    for commit in &commits.commits {
        table.row([
            commit.sha.get(..7).unwrap_or(&commit.sha).to_owned(),
            (commit.committed_at.as_deref())
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .map_or_else(|| "-".to_owned(), |at| crate::ui::ago(at.to_utc(), now)),
            commit
                .author
                .as_deref()
                .map_or_else(|| "-".to_owned(), crate::ui::escaped),
            crate::ui::escaped(&commit.message),
        ]);
    }
    out.list(&commits, &table)
}

pub(super) fn tree(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let query = GithubTreeQuery {
        repository: required_repository(matches)?,
        path: matches.get_one::<String>("path").cloned(),
        git_ref: matches.get_one::<String>("ref").cloned(),
        glob: matches.get_one::<String>("match").cloned(),
    };
    let tree: GithubTreeView = read_repository(root, "tree", &query)?;
    refuse_missing_path(&query, &tree)?;
    out.reply(&tree, || {
        if tree.paths.is_empty() {
            crate::ui::note(format_args!(
                "No files in {} at {}.",
                tree.repository, tree.git_ref
            ));
        }
        for path in &tree.paths {
            crate::ui::stream(path);
        }
        if tree.truncated {
            crate::ui::note(
                "The listing is cut short: name a directory or a narrower --match to see the rest.",
            );
        }
    })
}

/// A `--path` with nothing under it names nothing, as `github cat` says of a file.
fn refuse_missing_path(query: &GithubTreeQuery, tree: &GithubTreeView) -> Result<(), Error> {
    let path = query
        .path
        .as_deref()
        .map(|path| path.trim_matches('/'))
        .filter(|path| !path.is_empty());
    match path {
        Some(path) if query.glob.is_none() && tree.paths.is_empty() && !tree.truncated => {
            Err(Error::not_found(format!(
                "No path {path} at {} in {}.",
                tree.git_ref, tree.repository
            )))
        }
        _ => Ok(()),
    }
}

pub(super) fn cat(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let query = GithubFileQuery {
        repository: required_repository(matches)?,
        path: matches
            .get_one::<String>("path")
            .expect("path is required")
            .clone(),
        git_ref: matches.get_one::<String>("ref").cloned(),
    };
    let file: GithubFileView = read_repository(root, "file", &query)?;
    out.reply(&file, || match &file.body {
        GithubFileBody::Text { content } => {
            #[expect(
                clippy::disallowed_methods,
                reason = "a file's bytes, printed exactly so a redirect keeps the file"
            )]
            let mut stdout = crate::ui::relayed_stdout();
            let _ = std::io::Write::write_all(&mut stdout, content.as_bytes());
        }
        GithubFileBody::Withheld { note } => crate::ui::note(note),
    })
}

pub(super) fn workflow(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let repository = required_repository(leaf_matches(root))?;
    let builds = in_cloud(root, async |_, credential| builds(credential).await)?;
    let built = builds
        .repositories
        .iter()
        .find(|built| built.repository.eq_ignore_ascii_case(repository.as_str()));
    let template = built.map_or("build", |built| built.template.as_str());
    let content = builds
        .templates
        .get(template)
        .ok_or_else(|| Error::unavailable("Ployz Cloud offered no workflow for this repository"))?;
    let reply = json!({
        "repository": built.map_or(repository.as_str(), |built| built.repository.as_str()),
        "path": builds.path,
        "template": template,
        "workflow": built.map(|built| built.workflow),
        "content": content,
    });
    out.reply(&reply, || {
        match built {
            Some(BuildRepository { workflow: Workflow::Ready, repository, .. }) => {
                crate::ui::note(format_args!("{repository} already holds this file."));
            }
            Some(built) => {
                let branch = built.default_branch.as_deref().unwrap_or("its default branch");
                crate::ui::note(format_args!(
                    "Commit this as {} on {branch} in {}.",
                    builds.path, built.repository
                ));
                if let Some(rule_branch) = &built.rule_branch {
                    crate::ui::note(format_args!(
                        "To skip pushes to other branches, set the repository variable PLOYZ_BRANCH to {rule_branch}, unless it has a preview rule."
                    ));
                }
            }
            None => crate::ui::note(format_args!(
                "Ployz builds nothing from {repository} yet. Commit this as {} for GitHub to build it.",
                builds.path
            )),
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "the file's bytes, printed exactly so a redirect keeps the file"
        )]
        let mut stdout = crate::ui::relayed_stdout();
        let _ = std::io::Write::write_all(&mut stdout, content.as_bytes());
    })
}

fn required_repository(matches: &ArgMatches) -> Result<RepositoryName, Error> {
    repository_name(
        matches
            .get_one::<String>("repository")
            .expect("repository is required"),
    )
}

fn repository_name(given: &str) -> Result<RepositoryName, Error> {
    RepositoryName::parse(given)
        .map_err(|_| Error::usage("Expected a repository as OWNER/REPO, like acme/web"))
}

/// `GET /api/cli/github/<route>` with `query`'s fields as its query string; Cloud's
/// refusal, such as no readable repository by that name, as the error.
pub(super) fn read_repository<T: DeserializeOwned>(
    root: &ArgMatches,
    route: &str,
    query: &impl Serialize,
) -> Result<T, Error> {
    let mut url = reqwest::Url::parse("ployz:/").expect("a constant URL parses");
    if let serde_json::Value::Object(fields) = json!(query) {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in fields {
            if let serde_json::Value::String(value) = value {
                pairs.append_pair(&key, &value);
            }
        }
    }
    let path = format!("github/{route}?{}", url.query().unwrap_or_default());
    in_cloud(root, async |_, credential| {
        match cloud::account::call(credential, Method::GET, &path, None).await {
            Err(LoginError::Status { body, .. })
                if let Some(refused) = cloud::account::refusal(body.as_bytes()) =>
            {
                Ok(Err(refused.into()))
            }
            reply => reply.map(Ok),
        }
    })?
}

pub(super) fn disconnect(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let account = leaf_matches(root)
        .get_one::<String>("account")
        .expect("account is required");
    if account.is_empty()
        || account.len() > 39
        || !account
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(Error::usage("Expected a GitHub login, like acme"));
    }
    let path = format!("github/{account}");
    let removed: Disconnected = in_cloud(root, async |_, credential| {
        found(cloud::account::call(credential, Method::DELETE, &path, None).await)
    })?
    .ok_or_else(|| not_found("No GitHub account by that login in this Organization"))?;
    let done = out.done(
        &removed,
        format_args!(
            "Disconnected {} from this Organization.",
            removed.disconnected.account
        ),
    )?;
    crate::ui::note(format_args!(
        "Uninstall the App on GitHub to revoke its access: {}",
        removed.uninstall_url
    ));
    Ok(done)
}

fn repositories<T: serde::Serialize>(
    value: &T,
    connection: &Connection,
    workflows: &[BuildRepository],
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    for installation in &connection.installations {
        let by = installation
            .connected_by
            .as_deref()
            .map(|name| format!(", connected by {name}"))
            .unwrap_or_default();
        let noun = if installation.repositories == 1 {
            "repository"
        } else {
            "repositories"
        };
        crate::ui::note(format_args!(
            "{}: {} {noun}{by}.",
            installation.account, installation.repositories
        ));
    }
    let mut table = Table::new(
        ["REPOSITORY", "VISIBILITY", "DEFAULT BRANCH", "WORKFLOW"],
        "No repositories yet.",
    );
    for repository in &connection.repositories {
        let workflow = workflows
            .iter()
            .find(|built| {
                built
                    .repository
                    .eq_ignore_ascii_case(&repository.repository)
            })
            .map_or_else(|| Cell::from(""), |built| built.workflow.cell());
        table.row([
            Cell::from(repository.repository.to_string()),
            Cell::from(if repository.private {
                "private"
            } else {
                "public"
            }),
            Cell::from(repository.default_branch.to_string()),
            workflow,
        ]);
    }
    out.list(value, &table)
}

/// Cloud's 404 as `None`.
fn found<T>(reply: Result<T, LoginError>) -> Result<Option<T>, LoginError> {
    match reply {
        Ok(value) => Ok(Some(value)),
        Err(LoginError::Status { status: 404, .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

fn not_found(message: &'static str) -> Error {
    Error::not_found(message).hint(Hint::Next("ployz github ls".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_path_with_nothing_under_it_is_not_found() {
        let repository = RepositoryName::parse("octocat/Hello-World").unwrap();
        let query = |path: Option<&str>, glob: Option<&str>| GithubTreeQuery {
            repository: repository.clone(),
            path: path.map(str::to_owned),
            git_ref: None,
            glob: glob.map(str::to_owned),
        };
        let empty = GithubTreeView {
            repository: repository.clone(),
            git_ref: "master".to_owned(),
            paths: Vec::new(),
            truncated: false,
        };
        let refused = refuse_missing_path(&query(Some("nodir/"), None), &empty).unwrap_err();
        assert_eq!(refused.report().code, RpcErrorCode::NotFound);
        assert_eq!(
            refused.to_string(),
            "No path nodir at master in octocat/Hello-World."
        );
        refuse_missing_path(&query(None, None), &empty).unwrap();
        refuse_missing_path(&query(Some("src"), Some("*.rs")), &empty).unwrap();
    }
}
