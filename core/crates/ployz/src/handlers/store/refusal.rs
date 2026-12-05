//! How a Store refusal becomes this command's failure, and the retry line it names.

use clap::ArgMatches;
use ployz_agent_tools::Confirmation;
use ployz_core::{Hint, RpcErrorCode};
use ployz_store::Stale;

use super::super::Error;
use super::{Store, next};
use crate::cli::Rerun;
use crate::cloud::account::StoreCallError;

impl From<StoreCallError> for Error {
    fn from(error: StoreCallError) -> Self {
        match error {
            StoreCallError::Refused(mut error) => {
                if error.code == RpcErrorCode::Conflict {
                    Stale::keep_version(&mut error.details);
                }
                error.into()
            }
            StoreCallError::Cloud(error) => error.into(),
            StoreCallError::Stopped(failure) => failure,
        }
    }
}

impl Store<'_> {
    /// This command's failure for a Store error: an ambiguous Project is fixed by
    /// linking this directory to one, after which the same command runs as typed.
    pub(crate) fn fail(&self, error: impl Into<Refusal>) -> Error {
        let Refusal { error, hint } = with_next(
            error,
            |refusal| {
                refusal.code == RpcErrorCode::Ambiguous
                    && ployz_store::lists_projects(&refusal.details)
            },
            || next(self.matches, &["link", "--project", "PROJECT"]),
        );
        let error = super::super::deploy::linked::held(error, |id| {
            self.then(&["approval", "wait", id]).line()
        });
        Error::from(error).hint(hint)
    }

    pub(crate) fn then(&self, words: &[&str]) -> Rerun {
        then_run(self.matches, words)
    }

    /// This command line again, with what [`Self::retrying`] gives it.
    pub(crate) fn again(&self) -> Rerun {
        Rerun::again(self.root)
    }

    /// This command's failure for a Store error; a refusal to delete Volume data names
    /// this command again with `--yes`, which says yes to exactly what the Store lists
    /// then. A pinned version the Store's review no longer refines keeps the hint it had,
    /// with no `--yes`: the plan moved since it was reviewed, so it is reviewed again
    /// at the version the refusal names.
    pub(crate) fn accepting(&self, error: impl Into<Refusal>) -> Error {
        let refusal = match error.into() {
            Refusal {
                error: StoreCallError::Refused(error),
                hint,
            } if error.code == RpcErrorCode::ConfirmationRequired => {
                let flag = self.version_flag();
                let reviewed = Confirmation::of(&error.details).version;
                let stale = self
                    .matches
                    .try_get_one::<String>(flag)
                    .ok()
                    .flatten()
                    .zip(reviewed.as_deref())
                    .is_some_and(|(pinned, version)| !super::refines(pinned, version));
                Refusal {
                    error: StoreCallError::Refused(error),
                    hint: match stale {
                        true => hint,
                        false => Some(self.again().switch("yes").into()),
                    },
                }
            }
            refusal => refusal,
        };
        self.fail(refusal)
    }

    /// A deploy's refusal about the review it named. A conflict handing back the
    /// fresh review (`details.diff`) names this command again at its version; any
    /// other conflict names `read`, as [`with_refresh_hint`] does.
    pub(crate) fn at_review(&self, error: impl Into<Refusal>, read: &str) -> Refusal {
        let refusal = error.into();
        let fresh = match &refusal.error {
            StoreCallError::Refused(error) if error.code == RpcErrorCode::Conflict => {
                Stale::of(&error.details).version
            }
            StoreCallError::Refused(_) | StoreCallError::Cloud(_) | StoreCallError::Stopped(_) => {
                None
            }
        };
        match fresh {
            Some(version) => with_next(
                refusal,
                |_| true,
                || self.again().set(self.version_flag(), &version).line(),
            ),
            None => with_refresh_hint(refusal, self.matches, read),
        }
    }

    /// The flag this command passes a reviewed version with: `discard`'s and
    /// `history`'s `--version`, or `--expect-version` elsewhere. Read from the
    /// command tree: `ArgMatches` refuses unknown ids only in debug builds.
    fn version_flag(&self) -> &'static str {
        let path = super::super::command_path(self.root);
        if super::super::takes_value(path.split(' '), "version") {
            "version"
        } else {
            "expect-version"
        }
    }
}

/// The Volume names a refusal's `accept` lists, flat or by Environment: every string
/// of a list, whatever else it holds.
pub(super) fn accepted_names(confirmation: &Confirmation) -> Vec<String> {
    let names = |list: &serde_json::Value| {
        list.as_array()
            .into_iter()
            .flatten()
            .filter_map(|name| name.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    match &confirmation.written_accept {
        Some(serde_json::Value::Object(by_environment)) => {
            by_environment.values().flat_map(names).collect()
        }
        Some(list) => names(list),
        None => Vec::new(),
    }
}

/// `words`, run with the Ployz config, connection and context of the command line
/// `matches` parsed, and the `--why` an agent must give again.
pub(crate) fn then_run(matches: &ArgMatches, words: &[&str]) -> Rerun {
    let then = Rerun::then(matches, words);
    match matches.get_one::<String>("why") {
        Some(_) => then.placeholder("why", "REASON"),
        None => then,
    }
}

/// A Store error and the hint this command adds to it.
pub(crate) struct Refusal {
    pub(super) error: StoreCallError,
    pub(super) hint: Option<Hint>,
}

impl From<StoreCallError> for Refusal {
    fn from(error: StoreCallError) -> Self {
        Self { error, hint: None }
    }
}

/// A refused stale write names the `read` command that shows the fresh state.
pub(crate) fn with_refresh_hint(
    error: impl Into<Refusal>,
    matches: &ArgMatches,
    read: &str,
) -> Refusal {
    with_next(
        error,
        // A conflict that already names its next step (no Server: `ployz server add`) keeps it.
        |refusal| refusal.code == RpcErrorCode::Conflict && refusal.details.get("next").is_none(),
        || next(matches, &[read]),
    )
}

/// A refusal `when` picks, with no hint yet, names `next` as the command to run next.
pub(crate) fn with_next(
    error: impl Into<Refusal>,
    when: impl FnOnce(&ployz_core::RpcError) -> bool,
    next: impl FnOnce() -> String,
) -> Refusal {
    let mut refusal = error.into();
    if let (None, StoreCallError::Refused(error)) = (&refusal.hint, &refusal.error)
        && when(error)
    {
        refusal.hint = Some(Hint::Next(next()));
    }
    refusal
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::*;
    use super::*;

    /// The names a refusal's `accept` listed, read from the raw value: every string
    /// of a list, or of each list of an Environment map, and nothing else.
    fn names_listed_in(accept: Option<&serde_json::Value>) -> Vec<String> {
        let names = |list: &serde_json::Value| {
            list.as_array()
                .into_iter()
                .flatten()
                .filter_map(|name| name.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        };
        match accept {
            Some(serde_json::Value::Object(by_environment)) => {
                by_environment.values().flat_map(names).collect()
            }
            Some(list) => names(list),
            None => Vec::new(),
        }
    }

    #[test]
    fn the_names_a_refusal_accepts_keep_every_string_whatever_else_its_accept_holds() {
        let table = [
            ("absent", json!({})),
            ("null", json!({ "accept": null })),
            ("a number", json!({ "accept": 3 })),
            ("a flat list", json!({ "accept": ["data", "logs"] })),
            ("a mixed list", json!({ "accept": ["data", 7, "logs"] })),
            (
                "a name no Volume has",
                json!({ "accept": ["data", "Bad Name"] }),
            ),
            (
                "by Environment",
                json!({ "accept": { "production": ["data"], "staging": ["logs"] } }),
            ),
            (
                "by Environment with a mixed list",
                json!({ "accept": { "production": ["data", 7], "staging": 9 } }),
            ),
            ("an empty map", json!({ "accept": {} })),
        ];
        for (name, details) in table {
            assert_eq!(
                refusal::accepted_names(&Confirmation::of(&details)),
                names_listed_in(details.get("accept")),
                "{name}"
            );
        }
    }

    #[test]
    fn publish_is_not_a_command() {
        assert!(
            crate::cli::command()
                .try_get_matches_from(["ployz", "publish"])
                .is_err()
        );
    }

    #[test]
    fn a_refused_review_names_this_command_at_the_fresh_version() {
        let root = crate::cli::command()
            .try_get_matches_from(["ployz", "deploy", "--env", "staging"])
            .unwrap();
        let key = SealingKey::new(&[7; 32]).unwrap();
        let local = ConfigStore::open("sqlite::memory:", key).unwrap();
        let store = Store::for_test(
            Backend::Local(
                std::sync::Arc::new(local),
                Actor::system(OrganizationId::parse(LOCAL_ORGANIZATION).unwrap()),
            ),
            &root,
        );
        let next_of = |details| {
            let refusal = store.at_review(
                StoreCallError::Refused(
                    ployz_core::RpcError::conflict(String::from(
                        "This draft includes a pull request: review it and pass its version",
                    ))
                    .with_details(details),
                ),
                "diff",
            );
            Error::from(refusal.error).hint(refusal.hint).hints()
        };
        assert_eq!(
            next_of(json!({ "diff": { "version": "3:1:0.1" } })),
            [Hint::Next(
                "ployz deploy --env staging --expect-version 3:1:0.1".into()
            )]
        );
        assert_eq!(
            next_of(json!({})),
            [Hint::Next("ployz diff --env staging".into())]
        );
    }

    #[test]
    fn a_conflict_keeps_the_next_step_the_store_named() {
        let root = crate::cli::command()
            .try_get_matches_from(["ployz", "deploy", "--env", "staging"])
            .unwrap();
        let refused = |details| {
            StoreCallError::Refused(ployz_core::RpcError::conflict("refused").with_details(details))
        };
        let next_of = |error| {
            let refusal = with_refresh_hint(error, leaf_matches(&root), "diff");
            Error::from(refusal.error).hint(refusal.hint).hints()
        };
        assert_eq!(
            next_of(refused(json!({ "next": "ployz server add" }))),
            [Hint::Next("ployz server add".into())]
        );
        assert_eq!(
            next_of(refused(json!({}))),
            [Hint::Next("ployz diff --env staging".into())]
        );
    }
}
