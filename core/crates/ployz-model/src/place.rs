//! Where a Namespace sits: an Environment of a Project, a preview, Ployz's own, or a bare
//! name. An Environment is its Namespace, `{project}--{environment}`, so nothing stores the
//! pairing and anyone can read it back offline.

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use crate::{EnvironmentName, Namespace, PreviewNamespace, ProjectName, ValueError};

/// What joins a Project and an Environment in their Namespace. Neither name may hold it.
pub const PLACE_SEPARATOR: &str = "--";

const ENVIRONMENT_IDS: Uuid = Uuid::from_u128(0x3d62_b0a1_4372_4ebb_b2f4_af8d_307a_a0dd);

/// Where a Namespace sits.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Place {
    /// `{project}--{environment}`, or a `legacy` `{project}-production` made before 0.5.
    Environment {
        project: ProjectName,
        environment: EnvironmentName,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(optional, as = "Option<bool>")]
        legacy: bool,
    },
    /// A pull request's preview, `pv-…`.
    Preview { namespace: Namespace },
    /// Ployz's own infrastructure.
    System,
    /// Any other Namespace. It is shown by its name, never split.
    Bare { namespace: Namespace },
}

impl Namespace {
    /// The Namespace of `environment` in `project`.
    ///
    /// # Errors
    /// Refuses when the joined name is longer than a Namespace may be.
    pub fn for_place(
        project: &ProjectName,
        environment: &EnvironmentName,
    ) -> Result<Self, ValueError> {
        Self::parse(format!("{project}{PLACE_SEPARATOR}{environment}"))
    }

    /// Where this Namespace sits.
    #[must_use]
    pub fn place(&self) -> Place {
        if self.is_system() {
            return Place::System;
        }
        if PreviewNamespace::of(self).is_some() {
            return Place::Preview {
                namespace: self.clone(),
            };
        }
        match self.as_str().split_once(PLACE_SEPARATOR) {
            Some((project, environment)) => joined(project, environment, false),
            None => self.legacy_production(),
        }
        .unwrap_or_else(|| Place::Bare {
            namespace: self.clone(),
        })
    }

    /// Every Environment made before 0.5 was a Project's `production`, joined by one hyphen.
    fn legacy_production(&self) -> Option<Place> {
        let project = self.as_str().strip_suffix("-production")?;
        joined(project, "production", true)
    }

    /// The ID a Sealed value and a key's place name this Namespace's Environment by:
    /// derived from the Namespace alone, so every client computes the same one offline.
    #[must_use]
    pub fn environment_id(&self) -> Uuid {
        Uuid::new_v5(&ENVIRONMENT_IDS, self.as_str().as_bytes())
    }
}

fn joined(project: &str, environment: &str, legacy: bool) -> Option<Place> {
    Some(Place::Environment {
        project: ProjectName::parse(project).ok()?,
        environment: EnvironmentName::parse(environment).ok()?,
        legacy,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MachineId, RuleId};

    fn namespace(value: &str) -> Namespace {
        Namespace::parse(value).unwrap()
    }

    #[test]
    fn a_place_round_trips_through_its_namespace() {
        let project = ProjectName::parse("shop").unwrap();
        let environment = EnvironmentName::parse("pr-12").unwrap();
        let joined = Namespace::for_place(&project, &environment).unwrap();
        assert_eq!(joined.as_str(), "shop--pr-12");
        assert_eq!(
            joined.place(),
            Place::Environment {
                project,
                environment,
                legacy: false
            }
        );
    }

    #[test]
    fn names_that_would_not_split_back_are_refused() {
        for refused in ["my--shop", "ab", "Shop", "-shop", ""] {
            assert!(ProjectName::parse(refused).is_err(), "{refused}");
        }
        for refused in ["pr--12", "Prod", "prod-", ""] {
            assert!(EnvironmentName::parse(refused).is_err(), "{refused}");
        }
        let project = ProjectName::parse("a".repeat(40)).unwrap();
        let environment = EnvironmentName::parse("b".repeat(22)).unwrap();
        assert!(Namespace::for_place(&project, &environment).is_err());
        let environment = EnvironmentName::parse("b".repeat(21)).unwrap();
        assert_eq!(
            Namespace::for_place(&project, &environment)
                .unwrap()
                .as_str()
                .len(),
            63
        );
    }

    #[test]
    fn a_namespace_that_is_no_environment_keeps_its_name() {
        assert_eq!(namespace("ployz-system").place(), Place::System);
        let preview = PreviewNamespace::mint(
            &RuleId::parse("00112233445566778899aabbccddeeff").unwrap(),
            &MachineId::parse("1".repeat(32)).unwrap(),
            [0, 0xc0, 0xff, 0xee],
        );
        assert_eq!(
            preview.namespace().place(),
            Place::Preview {
                namespace: preview.namespace().clone()
            }
        );
        for bare in [
            "shop-staging",
            "ab--prod",
            "ab-production",
            "a--b--c",
            "pv-shop",
        ] {
            let Ok(bare) = Namespace::parse(bare) else {
                continue;
            };
            assert_eq!(
                bare.place(),
                Place::Bare {
                    namespace: bare.clone()
                },
                "{bare}"
            );
        }
    }

    #[test]
    fn a_namespace_reads_as_its_project_and_environment() {
        for (namespace_name, project, environment, legacy) in [
            ("shop--staging", "shop", "staging", false),
            ("shop--production", "shop", "production", false),
            ("shop-production", "shop", "production", true),
            ("my-app-production", "my-app", "production", true),
        ] {
            assert_eq!(
                namespace(namespace_name).place(),
                Place::Environment {
                    project: ProjectName::parse(project).unwrap(),
                    environment: EnvironmentName::parse(environment).unwrap(),
                    legacy
                },
                "{namespace_name}"
            );
        }
    }

    #[test]
    fn an_environment_id_never_changes_because_sealed_values_name_it() {
        assert_eq!(
            namespace("shop--production").environment_id().to_string(),
            "314faa12-065b-5eb4-bfe7-e8cb8a6d3bea"
        );
        assert_ne!(
            namespace("shop--production").environment_id(),
            namespace("shop--staging").environment_id()
        );
        assert_eq!(
            namespace("shop-production").environment_id().to_string(),
            "94a70df1-7bd7-5310-bd5b-68cf7de5dd9f"
        );
    }
}
