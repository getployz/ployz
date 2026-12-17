//! The Baton's rules, each one a Machine checks alone: the start gate, the pass, the take,
//! and what a daemon start stops. The record they read and write is
//! [`ployz_core::baton`]; the caller reads each fact (Docker's running Containers, each
//! Volume's newest snapshot) and writes the record each decision returns.

use std::cmp::Ordering;

use ployz_core::baton::{
    Fault, Fresh, Held, Ids, Kind, Mount, Number, Pass, Passed, Passing, Proof, Record, Started,
    To, past_closed,
};

/// Whether Docker keeps the spec's restart policy for a Container. A Container that mounts
/// a governed Volume gets `no`: only this Machine starts it, through [`admit_start`], and
/// its supervisor restarts it as the spec's policy would.
#[must_use]
pub const fn docker_restarts(governed: bool) -> bool {
    !governed
}

/// How long the supervisor waits before it restarts the Service Container a Held record
/// names, which died with `exit` after `restarts` restarts in a row, as Docker would under
/// the spec's `policy`: `None` when the policy keeps it down.
#[must_use]
pub fn restart_after(
    policy: ployz_core::RestartPolicy,
    exit: i64,
    restarts: u32,
) -> Option<std::time::Duration> {
    let restarts_it = match policy {
        ployz_core::RestartPolicy::No => false,
        ployz_core::RestartPolicy::Always | ployz_core::RestartPolicy::UnlessStopped => true,
        ployz_core::RestartPolicy::OnFailure {
            maximum_retry_count,
        } => exit != 0 && maximum_retry_count.is_none_or(|most| i64::from(restarts) < most),
    };
    let millis = 100_u64
        .saturating_mul(1_u64 << restarts.min(10))
        .min(60_000);
    restarts_it.then(|| std::time::Duration::from_millis(millis))
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Starter<I: Ids> {
    Run { number: Number, run: I::Run },
    Supervisor,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Start<I: Ids> {
    pub by: Starter<I>,
    pub service: I::Service,
    pub container: I::Container,
    pub kind: Kind,
    /// The governed Volumes the Container mounts, each with its newest snapshot here.
    pub volumes: Vec<(I::Volume, Option<I::Point>)>,
    /// A Container other than this one that runs on one of those Volumes.
    pub beside: Option<I::Container>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum StartRefused<I: Ids> {
    /// No Held record here: never held, passed on, or a pass is under way.
    NotHeld,
    /// The Container mounts other governed Volumes than the record names.
    Volumes,
    /// The run names a number this Machine doesn't hold.
    Number {
        held: Number,
    },
    /// Another run owns the number.
    Owner {
        owner: I::Run,
    },
    /// The first start under the number finds a Volume written since its point.
    Point {
        volume: I::Volume,
    },
    /// The supervisor restarts only the Service Container the record names.
    Unnamed,
    /// The Baton came from another Server for another Service.
    Service {
        moved: I::Service,
    },
    Beside {
        running: I::Container,
    },
}

/// Whether `record` admits `start`, and the record to write before Docker starts it.
///
/// # Errors
/// The first rule the start breaks.
pub fn admit_start<I: Ids>(
    record: Option<&Record<I>>,
    start: &Start<I>,
) -> Result<Held<I>, StartRefused<I>> {
    let Some(held) = record.and_then(Record::held) else {
        return Err(StartRefused::NotHeld);
    };
    let mounted = start.volumes.iter().map(|(volume, _)| volume);
    if !same_set(mounted, held.volumes.iter().map(|mount| &mount.volume)) {
        return Err(StartRefused::Volumes);
    }
    if held.moved
        && let Some(moved) = &held.service
        && *moved != start.service
    {
        return Err(StartRefused::Service {
            moved: moved.clone(),
        });
    }
    match &start.by {
        Starter::Run { number, run } => {
            if *number != held.number {
                return Err(StartRefused::Number { held: held.number });
            }
            if *run != held.owner {
                return Err(StartRefused::Owner {
                    owner: held.owner.clone(),
                });
            }
            if held.started.is_empty() {
                for mount in &held.volumes {
                    let newest = start
                        .volumes
                        .iter()
                        .find(|(volume, _)| *volume == mount.volume)
                        .and_then(|(_, newest)| newest.as_ref());
                    if mount.point.is_some() && mount.point.as_ref() != newest {
                        return Err(StartRefused::Point {
                            volume: mount.volume.clone(),
                        });
                    }
                }
            }
        }
        Starter::Supervisor => {
            if start.kind != Kind::Service || held.service_container() != Some(&start.container) {
                return Err(StartRefused::Unnamed);
            }
        }
    }
    if let Some(running) = &start.beside {
        return Err(StartRefused::Beside {
            running: running.clone(),
        });
    }
    let mut admitted = held.clone();
    admitted.service = Some(start.service.clone());
    admitted.moved = false;
    admitted.never_started = false;
    admitted
        .started
        .retain(|started| started.container != start.container);
    admitted.started.push(Started {
        container: start.container.clone(),
        kind: start.kind,
    });
    Ok(admitted)
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Begin<I: Ids> {
    /// Write this, then stop, list, set read-only and fix the point.
    Passing(Passing<I>),
    /// The same run already passed this number: its outcome, from disk.
    Answer(Record<I>),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum PassRefused<I: Ids> {
    NotHeld,
    /// This Machine holds another number.
    Number {
        held: Number,
    },
    /// Another run passed this number.
    PassedBy {
        run: I::Run,
    },
    /// A pass is under way.
    Passing,
    /// The successor's Volumes don't match the held ones one for one.
    Volumes,
    /// A pass to another Machine reuses the point the last pass fixed, and something
    /// started since, or that pass fixed none.
    StartedSince,
}

/// Whether `record` admits `pass`. A pass of a held number is admitted from any run; once
/// it ended, the run that made it gets its outcome again and any other is refused, naming
/// it.
///
/// # Errors
/// Why the pass can't begin.
pub fn begin_pass<I: Ids>(
    record: Option<&Record<I>>,
    pass: &Pass<I>,
) -> Result<Begin<I>, PassRefused<I>> {
    let held = match record {
        None => return Err(PassRefused::NotHeld),
        Some(Record::Passing(_)) => return Err(PassRefused::Passing),
        Some(Record::Passed(passed)) => {
            return match passed.number.cmp(&pass.number) {
                Ordering::Equal if passed.run == pass.run => {
                    Ok(Begin::Answer(Record::Passed(passed.clone())))
                }
                Ordering::Equal => Err(PassRefused::PassedBy {
                    run: passed.run.clone(),
                }),
                Ordering::Less | Ordering::Greater => Err(PassRefused::NotHeld),
            };
        }
        Some(Record::Held(held)) => held,
    };
    if held.number == pass.number.next() {
        return if held.owner == pass.run {
            Ok(Begin::Answer(Record::Held(held.clone())))
        } else {
            Err(PassRefused::PassedBy {
                run: held.owner.clone(),
            })
        };
    }
    if held.number != pass.number {
        return Err(PassRefused::Number { held: held.number });
    }
    let successors = match pass.to {
        To::Nobody => 0,
        To::Itself | To::Machine(_) => held.volumes.len(),
    };
    if pass.volumes.len() != successors {
        return Err(PassRefused::Volumes);
    }
    let reuses = pass
        .volumes
        .iter()
        .zip(&held.volumes)
        .any(|(successor, mine)| {
            successor.point.is_none() && (!held.started.is_empty() || mine.point.is_none())
        });
    if matches!(pass.to, To::Machine(_)) && reuses {
        return Err(PassRefused::StartedSince);
    }
    Ok(Begin::Passing(Passing {
        held: held.clone(),
        pass: pass.clone(),
    }))
}

/// Whether the pass needs a signed Service version naming its successor's Volumes: it goes
/// to another Machine or changes the Volumes. Otherwise Operator scope is enough.
#[must_use]
pub fn needs_signed_version<I: Ids>(held: &Held<I>, pass: &Pass<I>) -> bool {
    match pass.to {
        To::Machine(_) => true,
        To::Nobody => false,
        To::Itself => {
            held.volumes.len() != pass.volumes.len()
                || held
                    .volumes
                    .iter()
                    .zip(&pass.volumes)
                    .any(|(mine, successor)| {
                        successor.volume != mine.volume || successor.point.is_some()
                    })
        }
    }
}

/// The Volumes that leave this Machine's Held set, which the pass sets read-only.
#[must_use]
pub fn leaving<I: Ids>(passing: &Passing<I>) -> Vec<I::Volume> {
    let stays = |volume: &I::Volume| {
        matches!(passing.pass.to, To::Itself)
            && passing
                .pass
                .volumes
                .iter()
                .any(|successor| successor.volume == *volume)
    };
    passing
        .held
        .volumes
        .iter()
        .map(|mount| &mount.volume)
        .filter(|volume| !stays(volume))
        .cloned()
        .collect()
}

/// A copy on this Machine of a Volume a pass gives, as the pass reads it before it begins.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Here<I: Ids> {
    /// A root of the Volume, which the pass sets read-only.
    Root(I::Volume),
    /// A slot no write here made, holding `volume` at `point`.
    Mirror { volume: I::Volume, point: I::Point },
    /// A slot holding writes made here: a departure or a cut parked a root of the Volume.
    Parked(I::Volume),
}

/// The first Volume `passing` gives that it can't leave read-only from what is `here`.
/// Each needs a root the pass fences, or else a take that never landed: a Mirror of its
/// successor at the point the take would land it at, and no root of it parked here. A
/// root that departed before the pass is no longer one the pass can fence, so the pass
/// never ends with the data still this Machine's to hand on.
#[must_use]
pub fn unfenced<I: Ids>(passing: &Passing<I>, here: &[Here<I>]) -> Option<I::Volume> {
    let gives = leaving(passing);
    passing
        .held
        .volumes
        .iter()
        .enumerate()
        .filter(|(_, mine)| gives.contains(&mine.volume))
        .find(|(index, mine)| {
            if here.contains(&Here::Root(mine.volume.clone())) {
                return false;
            }
            let unlanded = passing.pass.volumes.get(*index).is_some_and(|successor| {
                mine.point.as_ref().is_some_and(|point| {
                    successor.point.as_ref() == Some(point)
                        && here.contains(&Here::Mirror {
                            volume: successor.volume.clone(),
                            point: point.clone(),
                        })
                })
            });
            !unlanded || here.contains(&Here::Parked(mine.volume.clone()))
        })
        .map(|(_, mine)| mine.volume.clone())
}

/// Whether the pass fixes a new point. A pass to another Machine reuses the one the last
/// pass fixed, which [`begin_pass`] checked.
#[must_use]
pub const fn fixes_point<I: Ids>(passing: &Passing<I>) -> bool {
    !matches!(passing.pass.to, To::Machine(_))
}

#[must_use]
pub fn point_written_before_start<I: Ids>(held: &Held<I>, written: &[I::Volume]) -> bool {
    held.started.is_empty()
        && held
            .volumes
            .iter()
            .any(|mount| mount.point.is_some() && written.contains(&mount.volume))
}

#[must_use]
pub fn kept_point<I: Ids>(
    held: &Held<I>,
    mount: &Mount<I>,
    written: &[I::Volume],
) -> Option<I::Point> {
    if held.started.is_empty() && !written.contains(&mount.volume) {
        mount.point.clone()
    } else {
        None
    }
}

#[must_use]
pub fn failed_steps<I: Ids>(passing: &Passing<I>, stopped: bool) -> Steps<I> {
    let held = &passing.held;
    let points: Option<Vec<_>> = held
        .volumes
        .iter()
        .map(|mount| {
            mount
                .point
                .clone()
                .map(|point| (mount.volume.clone(), point))
        })
        .collect();
    match points {
        Some(newest)
            if stopped
                && held.started.is_empty()
                && passing.pass.to == To::Itself
                && passing
                    .pass
                    .volumes
                    .iter()
                    .map(|mount| &mount.volume)
                    .eq(held.volumes.iter().map(|mount| &mount.volume)) =>
        {
            Steps::Done { newest }
        }
        _ => Steps::Failed { stopped },
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Steps<I: Ids> {
    /// Every Container stopped, every leaving Volume is read-only, and each Volume the
    /// successor names here that has a root has `newest` as its newest snapshot: the point
    /// the pass fixed. A Volume still to land keeps the point it lands at.
    Done { newest: Vec<(I::Volume, I::Point)> },
    /// A step failed, or a daemon start found the pass Passing. `stopped` says whether
    /// every stop was confirmed.
    Failed { stopped: bool },
}

#[must_use]
pub fn end_pass<I: Ids>(passing: &Passing<I>, steps: &Steps<I>) -> Record<I> {
    let Passing { held, pass } = passing;
    let next = |volumes: Vec<Mount<I>>, fault| {
        Record::Held(Held {
            number: held.number.next(),
            branch: held.branch.clone(),
            owner: pass.run.clone(),
            volumes,
            started: Vec::new(),
            skipped: held.skipped.clone(),
            fault,
            served: held.served,
            service: held.service.clone(),
            moved: held.moved,
            never_started: held.never_started,
        })
    };
    let newest = match steps {
        Steps::Failed { stopped } => {
            let volumes = held
                .volumes
                .iter()
                .map(|mount| Mount {
                    volume: mount.volume.clone(),
                    point: None,
                })
                .collect();
            let fault = if *stopped {
                Fault::Failed
            } else {
                Fault::MayRun
            };
            return next(volumes, Some(fault));
        }
        Steps::Done { newest } => newest,
    };
    match &pass.to {
        To::Itself => next(
            pass.volumes
                .iter()
                .map(|successor| Mount {
                    volume: successor.volume.clone(),
                    point: successor
                        .point
                        .clone()
                        .or_else(|| {
                            newest
                                .iter()
                                .find(|(fixed, _)| *fixed == successor.volume)
                                .map(|(_, point)| point.clone())
                        })
                        .or_else(|| {
                            held.volumes
                                .iter()
                                .find(|mount| mount.volume == successor.volume)
                                .and_then(|mount| mount.point.clone())
                        }),
                })
                .collect(),
            None,
        ),
        To::Machine(successor) => Record::Passed(Passed {
            number: held.number,
            branch: held.branch.clone(),
            run: pass.run.clone(),
            successor: Some(successor.clone()),
            volumes: pass
                .volumes
                .iter()
                .zip(&held.volumes)
                .map(|(successor, mine)| Mount {
                    volume: successor.volume.clone(),
                    point: successor.point.clone().or_else(|| mine.point.clone()),
                })
                .collect(),
            skipped: held.skipped.clone(),
            gave: held
                .volumes
                .iter()
                .map(|mount| mount.volume.clone())
                .collect(),
            service: held.service.clone(),
            signed: pass.signed,
            never_started: held.never_started,
        }),
        To::Nobody => Record::Passed(Passed {
            number: held.number,
            branch: held.branch.clone(),
            run: pass.run.clone(),
            successor: None,
            volumes: Vec::new(),
            skipped: held.skipped.clone(),
            gave: Vec::new(),
            service: held.service.clone(),
            signed: pass.signed,
            never_started: held.never_started,
        }),
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Take<I: Ids> {
    pub proof: Proof<I>,
    pub run: I::Run,
    pub me: I::Machine,
    pub service: Option<I::Service>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum TakeRefused<I: Ids> {
    /// The receipt names another successor, or the confirmation another target.
    NotMine,
    /// A genesis here, where the Service was held before.
    HeldBefore,
    /// A genesis names a Volume that isn't fresh here.
    Taken { volume: I::Volume },
    /// This Machine holds a number, or passes one, that the take doesn't answer.
    Holds { number: Number },
    /// A Held record from another branch is here: Retire it first.
    OtherBranch,
    /// The receipt is for a number this Machine already passed past.
    Stale,
    /// The confirmation was already spent here.
    Spent,
    /// No person signed the version the receipt's Volumes start under, and it doesn't
    /// hand back exactly what this Machine's last pass gave, at the points it gave them.
    Unsigned,
}

/// Whether `record` admits `take`, and the Held record to write. A resend from the run
/// that took, before anything started under the number, gets the record it wrote.
///
/// # Errors
/// The first rule the take breaks.
pub fn take<I: Ids>(record: Option<&Record<I>>, take: &Take<I>) -> Result<Held<I>, TakeRefused<I>> {
    let fresh = |number, branch, volumes, skipped, (service, moved), never_started| Held {
        number,
        branch,
        owner: take.run.clone(),
        volumes,
        started: Vec::new(),
        skipped,
        fault: None,
        served: false,
        service,
        moved,
        never_started,
    };
    let wanted = match &take.proof {
        Proof::Genesis(volumes) => {
            if record.is_some() {
                return Err(TakeRefused::HeldBefore);
            }
            if let Some((volume, _)) = volumes.iter().find(|(_, fresh)| *fresh == Fresh::Taken) {
                return Err(TakeRefused::Taken {
                    volume: volume.clone(),
                });
            }
            let mounts = volumes
                .iter()
                .map(|(volume, _)| Mount {
                    volume: volume.clone(),
                    point: None,
                })
                .collect();
            return Ok(fresh(
                Number::FIRST,
                None,
                mounts,
                Vec::new(),
                (take.service.clone(), false),
                false,
            ));
        }
        Proof::Receipt(receipt) => {
            if receipt.successor != take.me {
                return Err(TakeRefused::NotMine);
            }
            let handed_back = match record {
                Some(Record::Passed(passed)) => {
                    passed.branch == receipt.branch
                        && passed.number < receipt.number
                        && passed.skipped == receipt.skipped
                        && passed.gave.len() == passed.volumes.len()
                        && receipt.volumes
                            == passed
                                .gave
                                .iter()
                                .zip(&passed.volumes)
                                .map(|(volume, given)| Mount {
                                    volume: volume.clone(),
                                    point: given.point.clone(),
                                })
                                .collect::<Vec<_>>()
                }
                Some(Record::Held(_) | Record::Passing(_)) | None => false,
            };
            if !receipt.signed && !handed_back && !matches!(record, Some(Record::Held(_))) {
                return Err(TakeRefused::Unsigned);
            }
            fresh(
                receipt.number.next(),
                receipt.branch.clone(),
                receipt.volumes.clone(),
                receipt.skipped.clone(),
                (receipt.service.clone(), true),
                receipt.never_started,
            )
        }
        Proof::Confirmation(confirmation) => {
            if confirmation.target != take.me {
                return Err(TakeRefused::NotMine);
            }
            let wanted = fresh(
                confirmation.skipped.number.next(),
                Some(confirmation.branch.clone()),
                confirmation.volumes.clone(),
                confirmation
                    .before
                    .iter()
                    .chain([&confirmation.skipped])
                    .chain(&confirmation.handing_to)
                    .cloned()
                    .collect(),
                (take.service.clone(), take.service.is_some()),
                true,
            );
            if record.is_some_and(|record| record.branch() == Some(&confirmation.branch))
                && record.and_then(Record::held) != Some(&wanted)
            {
                return Err(TakeRefused::Spent);
            }
            wanted
        }
    };
    match record {
        None => Ok(wanted),
        Some(Record::Held(held)) if held.branch != wanted.branch => Err(TakeRefused::OtherBranch),
        Some(Record::Held(held)) if *held == wanted => Ok(wanted),
        Some(Record::Held(held)) => Err(TakeRefused::Holds {
            number: held.number,
        }),
        Some(Record::Passing(passing)) => Err(TakeRefused::Holds {
            number: passing.held.number,
        }),
        Some(Record::Passed(passed))
            if passed.branch == wanted.branch && passed.number >= wanted.number =>
        {
            Err(TakeRefused::Stale)
        }
        Some(Record::Passed(_)) => Ok(wanted),
    }
}

/// `record` naming `new` wherever it named `old`, for a Container a restore re-created
/// under a new ID, or `None` when it names no `old` or passed the number on.
#[must_use]
pub fn restored<I: Ids>(
    record: &Record<I>,
    old: &I::Container,
    new: &I::Container,
) -> Option<Record<I>> {
    let mut record = record.clone();
    let held = match &mut record {
        Record::Held(held) => held,
        Record::Passing(passing) => &mut passing.held,
        Record::Passed(_) => return None,
    };
    let mut named = false;
    for started in &mut held.started {
        if started.container == *old {
            started.container = new.clone();
            named = true;
        }
    }
    named.then_some(record)
}

#[must_use]
pub fn keeps_restored<I: Ids>(
    record: &Record<I>,
    replaced: &I::Container,
    mounted: &[I::Volume],
) -> bool {
    record.held().is_some_and(|held| {
        held.names(replaced)
            && same_set(
                mounted.iter(),
                held.volumes.iter().map(|mount| &mount.volume),
            )
    })
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Listing<I: Ids> {
    pub holder: I::Machine,
    pub line: I::Branch,
}

/// What this Server's peers said when it asked whether a holder on a newer branch lists it
/// among the holders a confirmation went past.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeersSay<I: Ids> {
    Skipped(Vec<Listing<I>>),
    NotListed,
    NoAnswer,
}

/// This Server learned that `holder`'s record on `line` lists it, while its own record was
/// on `branch`.
#[derive(Clone, Debug, Eq, Hash, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(bound = "")]
pub struct PassedOverMark<I: Ids> {
    pub branch: Option<I::Branch>,
    pub holder: I::Machine,
    pub line: I::Branch,
}

#[must_use]
pub fn mark_holds<I: Ids>(marked: Option<&PassedOverMark<I>>, own: Option<&Record<I>>) -> bool {
    marked.is_some_and(|mark| {
        own.and_then(Record::held)
            .is_some_and(|held| held.branch == mark.branch)
    })
}

#[must_use]
pub fn last_writer<I: Ids>(
    skipped: &[ployz_core::baton::Skipped<I>],
    machine: &I::Machine,
) -> bool {
    skipped
        .iter()
        .filter(|listed| listed.machine == *machine)
        .map(|listed| listed.number)
        .max()
        .is_some_and(|mine| {
            skipped
                .iter()
                .all(|other| other.machine == *machine || other.number < mine)
        })
}

#[must_use]
pub const fn never_started<I: Ids>(record: &Record<I>) -> bool {
    match record {
        Record::Held(held) => held.never_started,
        Record::Passing(passing) => passing.held.never_started,
        Record::Passed(passed) => passed.never_started,
    }
}

/// The branch of `holder`'s record when it holds or passes a line that lists `me` at a number
/// `own` has not closed.
#[must_use]
pub fn listing_line<'a, I: Ids>(
    holder: &'a Record<I>,
    me: &I::Machine,
    own: Option<&Record<I>>,
) -> Option<&'a I::Branch> {
    let held = match holder {
        Record::Held(held) => held,
        Record::Passing(passing) => &passing.held,
        Record::Passed(_) => return None,
    };
    let line = held.branch.as_ref()?;
    held.skipped
        .iter()
        .any(|skipped| skipped.machine == *me && !past_closed(own, me, skipped.number))
        .then_some(line)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MarkAnswer<I: Ids> {
    Listed,
    Cleared,
    Moved(I::Machine),
    Unknown,
}

/// What the marked holder's record, as it answered, says of the line that listed `me`: it
/// still lists it, the listing ended, the line passed to another Server, or nothing is known.
#[must_use]
pub fn mark_answer<I: Ids>(
    mark: &PassedOverMark<I>,
    me: &I::Machine,
    own: Option<&Record<I>>,
    holder: Option<&Record<I>>,
) -> MarkAnswer<I> {
    let Some(holder) = holder else {
        return MarkAnswer::Unknown;
    };
    if holder.branch() != Some(&mark.line) {
        return MarkAnswer::Unknown;
    }
    match holder {
        Record::Passed(passed) => passed
            .successor
            .clone()
            .map_or(MarkAnswer::Cleared, MarkAnswer::Moved),
        Record::Held(_) | Record::Passing(_) if listing_line(holder, me, own).is_some() => {
            MarkAnswer::Listed
        }
        Record::Held(_) | Record::Passing(_) => MarkAnswer::Cleared,
    }
}

/// The Containers a daemon start stops: each that runs on a governed Volume and that no
/// Held record names. `running` lists each running Container with the governed Volumes it
/// mounts.
#[must_use]
pub fn strays<'a, I: Ids>(
    held: impl IntoIterator<Item = &'a Held<I>> + Clone,
    running: &[(I::Container, Vec<I::Volume>)],
) -> Vec<I::Container> {
    running
        .iter()
        .filter(|(container, volumes)| {
            !volumes.is_empty() && !held.clone().into_iter().any(|held| held.names(container))
        })
        .map(|(container, _)| container.clone())
        .collect()
}

fn same_set<'a, T: Eq + 'a>(
    left: impl Iterator<Item = &'a T> + Clone,
    mut right: impl Iterator<Item = &'a T> + Clone,
) -> bool {
    left.clone()
        .all(|item| right.clone().any(|other| other == item))
        && right.all(|item| left.clone().any(|other| other == item))
}

#[cfg(test)]
mod tests {
    use ployz_core::{
        ContainerId, DeploymentLogId, MachineId, QualifiedService, SnapshotGuid, VolumeOrigin,
        baton::{Kind, MachineIds, Mount, Number, Proof, Receipt, Record},
    };

    use super::{
        MarkAnswer, PassedOverMark, Start, StartRefused, Starter, Steps, Take, TakeRefused,
        admit_start, failed_steps, keeps_restored, kept_point, mark_answer, take,
    };

    #[test]
    fn a_restored_copy_keeps_its_standing_only_on_exactly_its_records_volumes() {
        let held_on = VolumeOrigin::parse(&"a".repeat(64)).unwrap();
        let extra = VolumeOrigin::parse(&"b".repeat(64)).unwrap();
        let replaced = ContainerId::parse("c".repeat(64)).unwrap();
        let other = ContainerId::parse("d".repeat(64)).unwrap();
        let record = Record::<MachineIds>::Held(ployz_core::baton::Held {
            number: Number::FIRST,
            branch: None,
            owner: DeploymentLogId::parse("run-1").unwrap(),
            volumes: vec![Mount {
                volume: held_on,
                point: None,
            }],
            started: vec![ployz_core::baton::Started {
                container: replaced,
                kind: Kind::Service,
            }],
            skipped: Vec::new(),
            fault: None,
            served: false,
            service: None,
            moved: false,
            never_started: false,
        });
        assert!(keeps_restored(&record, &replaced, &[held_on]));
        assert!(!keeps_restored(&record, &replaced, &[held_on, extra]));
        assert!(!keeps_restored(&record, &replaced, &[extra]));
        assert!(!keeps_restored(&record, &other, &[held_on]));
    }

    #[test]
    fn a_mark_clears_only_once_its_holder_answers_that_the_listing_ended() {
        let me = MachineId::parse("a".repeat(32)).unwrap();
        let holder = MachineId::parse("b".repeat(32)).unwrap();
        let next = MachineId::parse("c".repeat(32)).unwrap();
        let line = ployz_core::authority::StepDigest::of("failover");
        let run = DeploymentLogId::parse("run-1").unwrap();
        let own = Record::Held(ployz_core::baton::Held::<MachineIds> {
            never_started: false,
            number: Number(7),
            branch: None,
            owner: run.clone(),
            volumes: Vec::new(),
            started: Vec::new(),
            skipped: Vec::new(),
            fault: None,
            served: true,
            service: None,
            moved: false,
        });
        let held = |branch, listed: bool| ployz_core::baton::Held::<MachineIds> {
            number: Number(8),
            branch: Some(branch),
            skipped: if listed {
                vec![ployz_core::baton::Skipped {
                    machine: me,
                    number: Number(7),
                }]
            } else {
                Vec::new()
            },
            ..match &own {
                Record::Held(own) => own.clone(),
                Record::Passing(_) | Record::Passed(_) => unreachable!(),
            }
        };
        let passed = |successor| {
            Record::Passed(ployz_core::baton::Passed::<MachineIds> {
                never_started: false,
                number: Number(8),
                branch: Some(line),
                run: run.clone(),
                successor,
                volumes: Vec::new(),
                skipped: Vec::new(),
                gave: Vec::new(),
                service: None,
                signed: true,
            })
        };
        let passing = Record::Passing(ployz_core::baton::Passing {
            held: held(line, true),
            pass: ployz_core::baton::Pass {
                number: Number(8),
                to: ployz_core::baton::To::Machine(next),
                run: run.clone(),
                volumes: Vec::new(),
                signed: true,
            },
        });
        let other = ployz_core::authority::StepDigest::of("another");
        let cases = [
            ("no answer", None, MarkAnswer::Unknown),
            (
                "still lists it",
                Some(Record::Held(held(line, true))),
                MarkAnswer::Listed,
            ),
            ("passing the line on", Some(passing), MarkAnswer::Listed),
            (
                "no longer lists it",
                Some(Record::Held(held(line, false))),
                MarkAnswer::Cleared,
            ),
            ("retired the line", Some(passed(None)), MarkAnswer::Cleared),
            (
                "passed the line on",
                Some(passed(Some(next))),
                MarkAnswer::Moved(next),
            ),
            (
                "on another line",
                Some(Record::Held(held(other, false))),
                MarkAnswer::Unknown,
            ),
        ];
        let mark = PassedOverMark::<MachineIds> {
            branch: None,
            holder,
            line,
        };
        for (case, answered, expected) in cases {
            assert_eq!(
                mark_answer(&mark, &me, Some(&own), answered.as_ref()),
                expected,
                "{case}"
            );
        }
    }

    #[test]
    fn a_pass_keeps_the_point_of_a_volume_not_written_beside_one_that_was() {
        let written = VolumeOrigin::parse(&"a".repeat(64)).unwrap();
        let unlanded = VolumeOrigin::parse(&"b".repeat(64)).unwrap();
        let held = ployz_core::baton::Held::<MachineIds> {
            never_started: false,
            number: Number::FIRST,
            branch: None,
            owner: DeploymentLogId::parse("run-1").unwrap(),
            volumes: vec![
                Mount {
                    volume: written,
                    point: Some(SnapshotGuid::new(7)),
                },
                Mount {
                    volume: unlanded,
                    point: Some(SnapshotGuid::new(9)),
                },
            ],
            started: Vec::new(),
            skipped: Vec::new(),
            fault: None,
            served: false,
            service: None,
            moved: false,
        };
        let points: Vec<_> = held
            .volumes
            .iter()
            .map(|mount| kept_point(&held, mount, &[written]))
            .collect();
        assert_eq!(points, vec![None, Some(SnapshotGuid::new(9))]);
        let pass_onto = |volumes: [VolumeOrigin; 2]| ployz_core::baton::Passing {
            pass: ployz_core::baton::Pass {
                signed: false,
                number: held.number,
                to: ployz_core::baton::To::Itself,
                run: held.owner.clone(),
                volumes: volumes
                    .into_iter()
                    .map(|volume| Mount {
                        volume,
                        point: None,
                    })
                    .collect(),
            },
            held: held.clone(),
        };
        assert_eq!(
            failed_steps(&pass_onto([written, unlanded]), true),
            Steps::Done {
                newest: vec![
                    (written, SnapshotGuid::new(7)),
                    (unlanded, SnapshotGuid::new(9))
                ],
            }
        );
        let swapped = VolumeOrigin::parse(&"c".repeat(64)).unwrap();
        assert_eq!(
            failed_steps(&pass_onto([written, swapped]), true),
            Steps::Failed { stopped: true }
        );
    }

    #[test]
    fn data_moved_in_for_one_service_starts_no_other_service() {
        let b = MachineId::random();
        let run = DeploymentLogId::parse("run-1").unwrap();
        let landed = VolumeOrigin::parse(&"b".repeat(64)).unwrap();
        let point = SnapshotGuid::new(7);
        let s = QualifiedService::parse("app/db").unwrap();
        let t = QualifiedService::parse("app/files").unwrap();
        let receipt = Receipt::<MachineIds> {
            never_started: false,
            number: Number::FIRST,
            branch: None,
            run: run.clone(),
            successor: b,
            volumes: vec![Mount {
                volume: landed,
                point: Some(point),
            }],
            skipped: Vec::new(),
            service: Some(s.clone()),
            signed: true,
        };
        let held = take(
            None,
            &Take {
                proof: Proof::Receipt(receipt),
                run: run.clone(),
                me: b,
                service: None,
            },
        )
        .unwrap();
        let record = Record::Held(held);
        let start = |service: &QualifiedService| Start::<MachineIds> {
            by: Starter::Run {
                number: Number::FIRST.next(),
                run: run.clone(),
            },
            service: service.clone(),
            container: ContainerId::parse("c".repeat(64)).unwrap(),
            kind: Kind::Service,
            volumes: vec![(landed, Some(point))],
            beside: None,
        };
        assert_eq!(
            admit_start(Some(&record), &start(&t)),
            Err(StartRefused::Service { moved: s.clone() })
        );
        assert!(admit_start(Some(&record), &start(&s)).is_ok());
    }

    #[test]
    fn an_unsigned_receipt_takes_back_only_the_exact_hand_over_this_server_made() {
        let b = MachineId::random();
        let run = DeploymentLogId::parse("run-1").unwrap();
        let mine = VolumeOrigin::parse(&"a".repeat(64)).unwrap();
        let theirs = VolumeOrigin::parse(&"c".repeat(64)).unwrap();
        let other = VolumeOrigin::parse(&"b".repeat(64)).unwrap();
        let receipt = |volume, point, run: &DeploymentLogId, number: Number| Receipt::<MachineIds> {
            never_started: false,
            number,
            branch: None,
            run: run.clone(),
            successor: b,
            volumes: vec![Mount {
                volume,
                point: Some(SnapshotGuid::new(point)),
            }],
            skipped: Vec::new(),
            service: None,
            signed: false,
        };
        let passed = Record::Passed(ployz_core::baton::Passed::<MachineIds> {
            never_started: false,
            number: Number::FIRST,
            branch: None,
            run: run.clone(),
            successor: Some(MachineId::random()),
            volumes: vec![Mount {
                volume: theirs,
                point: Some(SnapshotGuid::new(7)),
            }],
            skipped: Vec::new(),
            gave: vec![mine],
            service: None,
            signed: true,
        });
        let asked = |receipt| Take {
            proof: Proof::Receipt(receipt),
            run: run.clone(),
            me: b,
            service: None,
        };
        let back = Number::FIRST.next();
        assert_eq!(
            take(None, &asked(receipt(other, 7, &run, back))),
            Err(TakeRefused::Unsigned)
        );
        for wrong in [
            receipt(other, 7, &run, back),
            receipt(mine, 8, &run, back),
            receipt(mine, 7, &run, Number::FIRST),
        ] {
            assert_eq!(
                take(Some(&passed), &asked(wrong)),
                Err(TakeRefused::Unsigned)
            );
        }
        let later = DeploymentLogId::parse("run-2").unwrap();
        assert!(take(Some(&passed), &asked(receipt(mine, 7, &later, back.next()))).is_ok());
        assert!(take(Some(&passed), &asked(receipt(mine, 7, &run, back))).is_ok());
    }
}
