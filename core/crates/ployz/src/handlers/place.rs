//! The arguments authoring commands share: the `--project`/`--env` scope and the
//! Service names they take.

use std::collections::BTreeSet;

use clap::Arg;
use ployz_core::{EnvironmentName, Hint, Namespace, Place, ProjectName};

use super::Error;
use crate::cli::value;
use crate::env;

/// `--project`: which Project a command addresses.
pub(crate) fn project_arg() -> Arg {
    value("project", None)
        .env(env::PROJECT)
        .hide_env_values(true)
        .help("Project [default: the only Project that runs or is staged]")
}

/// `--project` and `--env`, which every Environment-scoped command takes.
pub(crate) fn scoped(command: clap::Command) -> clap::Command {
    command.arg(project_arg()).arg(
        value("env", None)
            .env(env::ENVIRONMENT)
            .hide_env_values(true)
            .help("Environment [default: production, else the Project's only one]"),
    )
}

/// The Namespace `at` names among `known`: the Namespaces the Servers run and the ones
/// staged here. A Project left out is the only one known; an Environment left out is the
/// Project's `production`, else its only one. A named Environment nothing runs or stages is
/// a new one, `{project}--{environment}`.
///
/// # Errors
/// `choice_required` when a name is left out and more than one fits, or when no Project is
/// known to take as the default.
pub(crate) fn resolve<'a>(
    at: &crate::scope::EnvironmentRef,
    known: impl IntoIterator<Item = &'a Namespace>,
) -> Result<Namespace, Error> {
    let mut places: Vec<(&Namespace, ProjectName, EnvironmentName, bool)> = known
        .into_iter()
        .filter_map(|namespace| match namespace.place() {
            Place::Environment {
                project,
                environment,
                legacy,
            } => Some((namespace, project, environment, legacy)),
            Place::Preview { .. } | Place::System | Place::Bare { .. } => None,
        })
        .collect();
    places.sort();
    places.dedup();
    let project = match &at.project {
        Some(project) => project.clone(),
        None => {
            let projects: BTreeSet<&ProjectName> = places.iter().map(|place| &place.1).collect();
            match projects.into_iter().collect::<Vec<_>>()[..] {
                [only] => only.clone(),
                [] => {
                    return Err(Error::choice_required(
                        "Nothing runs or is staged in a Project here yet; name one with --project.",
                    ));
                }
                ref several => {
                    return Err(Error::choice_required(
                        "More than one Project runs here; name one with --project.",
                    )
                    .hint(Hint::Valid(
                        several.iter().map(ToString::to_string).collect(),
                    )));
                }
            }
        }
    };
    places.retain(|place| place.1 == project);
    let environment = match &at.environment {
        Some(environment) => environment.clone(),
        None => {
            let environments: BTreeSet<&EnvironmentName> =
                places.iter().map(|place| &place.2).collect();
            let production = EnvironmentName::parse("production").expect("a valid name");
            match environments.into_iter().collect::<Vec<_>>()[..] {
                [] => production,
                _ if places.iter().any(|place| place.2 == production) => production,
                [only] => only.clone(),
                ref several => {
                    return Err(Error::choice_required(format!(
                        "{project} has more than one Environment and none is production; name one with --env."
                    ))
                    .hint(Hint::Valid(several.iter().map(ToString::to_string).collect())));
                }
            }
        }
    };
    // `{project}--{environment}` before a pre-0.5 `{project}-production` of the same place.
    let found = (places.iter())
        .filter(|place| place.2 == environment)
        .min_by_key(|place| place.3)
        .map(|place| place.0.clone());
    match found {
        Some(namespace) => Ok(namespace),
        None => Namespace::for_place(&project, &environment).map_err(|_| {
            Error::usage(format!(
                "{project} and {environment} together are longer than 63 characters; use shorter names."
            ))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::EnvironmentRef;

    fn at(project: Option<&str>, environment: Option<&str>) -> EnvironmentRef {
        EnvironmentRef {
            project: project.map(|name| ProjectName::parse(name).unwrap()),
            environment: environment.map(|name| EnvironmentName::parse(name).unwrap()),
        }
    }

    fn known(names: &[&str]) -> Vec<Namespace> {
        names
            .iter()
            .map(|name| Namespace::parse(*name).unwrap())
            .collect()
    }

    fn resolved(at: &EnvironmentRef, names: &[&str]) -> Result<String, String> {
        resolve(at, &known(names))
            .map(|namespace| namespace.to_string())
            .map_err(|error| error.to_string())
    }

    #[test]
    fn a_left_out_name_takes_the_only_project_and_its_production() {
        let names = ["shop--production", "shop--staging", "pv-12-shop", "loose"];
        assert_eq!(
            resolved(&at(None, None), &names).unwrap(),
            "shop--production"
        );
        assert_eq!(
            resolved(&at(None, Some("staging")), &names).unwrap(),
            "shop--staging"
        );
        assert_eq!(
            resolved(&at(None, None), &["shop--staging"]).unwrap(),
            "shop--staging"
        );
    }

    #[test]
    fn a_named_environment_nothing_runs_is_a_new_one_joined_by_two_hyphens() {
        assert_eq!(
            resolved(&at(Some("shop"), Some("qa")), &["shop--production"]).unwrap(),
            "shop--qa"
        );
        assert_eq!(
            resolved(&at(Some("blog"), None), &["shop--production"]).unwrap(),
            "blog--production"
        );
    }

    #[test]
    fn a_pre_0_5_production_namespace_is_kept_unless_a_joined_one_runs_too() {
        assert_eq!(
            resolved(&at(Some("shop"), None), &["shop-production"]).unwrap(),
            "shop-production"
        );
        assert_eq!(
            resolved(&at(None, None), &["shop-production", "shop--production"]).unwrap(),
            "shop--production"
        );
    }

    #[test]
    fn a_left_out_name_with_several_choices_asks_for_it() {
        for (at, names) in [
            (
                at(None, None),
                &["shop--production", "blog--production"][..],
            ),
            (at(None, None), &[][..]),
            (at(Some("shop"), None), &["shop--qa", "shop--staging"][..]),
        ] {
            let error = resolve(&at, &known(names)).unwrap_err();
            assert_eq!(
                error.report().code,
                ployz_core::RpcErrorCode::from(crate::ui::CHOICE_REQUIRED),
                "{names:?}"
            );
        }
    }
}
