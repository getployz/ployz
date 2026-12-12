//! Who holds a Volume, as every member Server proves it before any one becomes its Writer.
//!
//! A Server that holds nothing must show it from the Pool it knows is its own. Silence, an
//! answer without that proof, or a Pool it can't vouch for is a refusal that names the
//! Server, so no promote ever reads "didn't say" as "holds nothing".

use std::fmt;

use ployz_core::{MachineId, PoolRead, TrashId, VolumeCopy, VolumeCopyView};
use serde::{Deserialize, Serialize};

/// What one member Server answered when asked with proof, or why it didn't.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked<Id = MachineId> {
    pub id: Id,
    pub server: String,
    pub answer: Answer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Answer {
    View { view: Box<VolumeCopyView> },
    Silent { why: String },
}

/// One member as the census counts it: the copy it holds, if any, read from its own Pool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Counted<Id = MachineId> {
    pub id: Id,
    pub server: String,
    pub copy: Option<VolumeCopy>,
    pub pinned: Vec<TrashId>,
}

/// Every member's copy, each proven. Only [`judge`] makes one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Census<Id = MachineId> {
    members: Vec<Counted<Id>>,
}

impl<Id> Census<Id> {
    #[must_use]
    pub fn members(&self) -> &[Counted<Id>] {
        &self.members
    }
}

/// Why a member's answer proves nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Unproven {
    Silent {
        server: String,
        why: String,
    },
    Older {
        server: String,
    },
    Unhealthy {
        server: String,
        pool: String,
        health: String,
    },
    Cannot {
        server: String,
        why: String,
    },
}

impl Unproven {
    #[must_use]
    pub fn server(&self) -> &str {
        match self {
            Self::Silent { server, .. }
            | Self::Older { server }
            | Self::Unhealthy { server, .. }
            | Self::Cannot { server, .. } => server,
        }
    }

    /// The sentence a refusal says, naming the Server and the way forward.
    #[must_use]
    pub fn message(&self, volume: &str) -> String {
        match self {
            Self::Silent { server, why } => format!(
                "{server} {why}, so it can't show whether it holds a copy of {volume} that would become a second writer. Bring {server} back, or run ployz server forget {server} if it's gone for good."
            ),
            Self::Older { server } => format!(
                "{server} runs a Ployz too old to show whether it holds a copy of {volume}. Upgrade Ployz on {server}, then try again."
            ),
            Self::Unhealthy {
                server,
                pool,
                health,
            } => format!(
                "{server} can't show whether it holds a copy of {volume}, since its Pool {pool} is {health}. Repair the Pool on {server}, or run ployz server rm {server} to remove it."
            ),
            Self::Cannot { server, why } => format!(
                "{server} can't show whether it holds a copy of {volume}, since {why}. Fix that on {server}, or run ployz server rm {server} to remove it."
            ),
        }
    }
}

impl fmt::Display for Unproven {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message("the volume"))
    }
}

/// A Pool still lists every dataset while it is `DEGRADED`; any worse state may hide one.
fn readable(health: &str) -> bool {
    matches!(health, "ONLINE" | "DEGRADED")
}

/// The census of `asked`, or the first member, by name, whose answer proves nothing.
///
/// # Errors
/// Returns why a member can't be counted: it was silent, answered without proof, or read
/// a Pool it can't vouch for.
pub fn judge<Id>(asked: Vec<Asked<Id>>) -> Result<Census<Id>, Unproven> {
    let mut asked = asked;
    asked.sort_by(|a, b| a.server.cmp(&b.server));
    let mut members = Vec::with_capacity(asked.len());
    for Asked { id, server, answer } in asked {
        let view = match answer {
            Answer::Silent { why } => return Err(Unproven::Silent { server, why }),
            Answer::View { view } => *view,
        };
        match view.read {
            None | Some(PoolRead::Unknown) => return Err(Unproven::Older { server }),
            Some(PoolRead::Unproven { why }) => return Err(Unproven::Cannot { server, why }),
            Some(PoolRead::Pool { name, health, .. }) if !readable(&health) => {
                return Err(Unproven::Unhealthy {
                    server,
                    pool: name,
                    health,
                });
            }
            Some(PoolRead::Pool { .. } | PoolRead::Unheld) => {}
        }
        let Some(pinned) = view.pinned else {
            return Err(Unproven::Older { server });
        };
        members.push(Counted {
            id,
            server,
            copy: view.copy,
            pinned,
        });
    }
    Ok(Census { members })
}

#[cfg(test)]
mod tests {
    use ployz_core::{MachineId, PoolBy, PoolRead, VolumeCopy, VolumeCopyView, WriterEpoch};

    use super::{Answer, Asked, Unproven, judge};

    fn asked(server: &str, answer: Answer) -> Asked {
        Asked {
            id: MachineId::parse(server.repeat(32)).unwrap(),
            server: server.to_owned(),
            answer,
        }
    }

    fn view(read: Option<PoolRead>, copy: Option<VolumeCopy>) -> Answer {
        let pinned = matches!(read, Some(PoolRead::Pool { .. } | PoolRead::Unheld)).then(Vec::new);
        Answer::View {
            view: Box::new(VolumeCopyView { copy, read, pinned }),
        }
    }

    fn pool(health: &str) -> Option<PoolRead> {
        Some(PoolRead::Pool {
            name: "ployz".to_owned(),
            health: health.to_owned(),
            by: PoolBy::File,
        })
    }

    fn root() -> VolumeCopy {
        VolumeCopy::Root {
            readonly: false,
            newest: None,
            epoch: WriterEpoch::new(3),
            seed: false,
            mark: None,
            origin: None,
            placed: None,
        }
    }

    #[test]
    fn a_member_counts_as_holding_nothing_only_on_proof_from_its_own_pool() {
        let refused = |answer: Answer| {
            judge(vec![
                asked("a", view(pool("ONLINE"), Some(root()))),
                asked("b", answer),
            ])
            .unwrap_err()
        };
        assert_eq!(
            refused(Answer::Silent {
                why: "did not answer".to_owned()
            }),
            Unproven::Silent {
                server: "b".to_owned(),
                why: "did not answer".to_owned()
            }
        );
        assert_eq!(
            refused(view(None, None)),
            Unproven::Older {
                server: "b".to_owned()
            }
        );
        assert_eq!(
            refused(view(Some(PoolRead::Unknown), None)),
            Unproven::Older {
                server: "b".to_owned()
            }
        );
        assert_eq!(
            refused(view(
                Some(PoolRead::Unproven {
                    why: "it records a Pool but can't list Pools".to_owned()
                }),
                None
            )),
            Unproven::Cannot {
                server: "b".to_owned(),
                why: "it records a Pool but can't list Pools".to_owned()
            }
        );
        for health in ["FAULTED", "UNAVAIL", "SUSPENDED"] {
            assert_eq!(
                refused(view(pool(health), None)),
                Unproven::Unhealthy {
                    server: "b".to_owned(),
                    pool: "ployz".to_owned(),
                    health: health.to_owned()
                }
            );
        }
        for read in [pool("ONLINE"), pool("DEGRADED"), Some(PoolRead::Unheld)] {
            let census = judge(vec![
                asked("a", view(pool("ONLINE"), Some(root()))),
                asked("b", view(read, None)),
            ])
            .unwrap();
            let copies: Vec<bool> = census
                .members()
                .iter()
                .map(|member| member.copy.is_some())
                .collect();
            assert_eq!(copies, [true, false]);
        }
    }
}
