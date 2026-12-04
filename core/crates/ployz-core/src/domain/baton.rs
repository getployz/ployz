//! The Baton: the one right to start a stateful Service. Each Machine that held a Service
//! birth's Baton keeps one record of it, which only moves forward: Held, Passing, then
//! Passed or Held again under the next number. The decisions that move it live in
//! `ployz_decide::baton`.
//!
//! The record is generic over its identities so a model checks the same record with small
//! ones.

use std::{fmt::Debug, hash::Hash};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// The identities a Baton record names, on an uninhabited marker type.
pub trait Ids: Clone + Debug + Eq + Hash + 'static {
    type Machine: Clone + Debug + Eq + Hash + Ord + Serialize + DeserializeOwned;
    /// A Volume by its birth.
    type Volume: Clone + Debug + Eq + Hash + Ord + Serialize + DeserializeOwned;
    /// A snapshot by its GUID.
    type Point: Clone + Debug + Eq + Hash + Ord + Serialize + DeserializeOwned;
    type Container: Clone + Debug + Eq + Hash + Ord + Serialize + DeserializeOwned;
    /// The run of a Deploy or a person's command that owns a number.
    type Run: Clone + Debug + Eq + Hash + Ord + Serialize + DeserializeOwned;
    /// The digest of the Data Loss Confirmation a branch began from.
    type Branch: Clone + Debug + Eq + Hash + Ord + Serialize + DeserializeOwned;
}

/// A Baton's number. Each pass moves it on by one.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Number(pub u64);

impl Number {
    /// The number a genesis holds.
    pub const FIRST: Self = Self(1);

    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// One Machine's record of one Service birth's Baton.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "", tag = "state", rename_all = "snake_case")]
pub enum Record<I: Ids> {
    Held(Held<I>),
    Passing(Passing<I>),
    Passed(Passed<I>),
}

impl<I: Ids> Record<I> {
    /// The record as Held, when it is.
    #[must_use]
    pub const fn held(&self) -> Option<&Held<I>> {
        match self {
            Self::Held(held) => Some(held),
            Self::Passing(_) | Self::Passed(_) => None,
        }
    }

    /// The branch the record is on.
    #[must_use]
    pub const fn branch(&self) -> Option<&I::Branch> {
        match self {
            Self::Held(held) => held.branch.as_ref(),
            Self::Passing(passing) => passing.held.branch.as_ref(),
            Self::Passed(passed) => passed.branch.as_ref(),
        }
    }
}

/// The right to start the Service here under `number`.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "")]
pub struct Held<I: Ids> {
    pub number: Number,
    /// `None` on the line that began at the Service's genesis.
    pub branch: Option<I::Branch>,
    /// The only run that may start a Container under `number`.
    pub owner: I::Run,
    pub volumes: Vec<Mount<I>>,
    /// Every Container started under `number`, oldest first. The newest Service Container
    /// is the one the supervisor restarts.
    pub started: Vec<Started<I>>,
    /// The holders a Data Loss Confirmation went past, carried through every pass.
    pub skipped: Vec<Skipped<I>>,
    /// Why the pass that made this number failed.
    pub fault: Option<Fault>,
}

impl<I: Ids> Held<I> {
    /// The Service Container the supervisor restarts.
    #[must_use]
    pub fn service_container(&self) -> Option<&I::Container> {
        self.started
            .iter()
            .rev()
            .find(|started| started.kind == Kind::Service)
            .map(|started| &started.container)
    }

    /// Whether `container` started under this number.
    #[must_use]
    pub fn names(&self, container: &I::Container) -> bool {
        self.started
            .iter()
            .any(|started| &started.container == container)
    }
}

/// A Volume a Baton names, and the point a first start under the number must find newest.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "")]
pub struct Mount<I: Ids> {
    pub volume: I::Volume,
    /// `None` at a genesis and after a failed pass: the first start checks no point.
    pub point: Option<I::Point>,
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "")]
pub struct Started<I: Ids> {
    pub container: I::Container,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Service,
    /// A pre-deploy hook that mounts the Volume before the Service Container starts.
    Hook,
}

/// A holder a Data Loss Confirmation went past, and the last number seen there.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "")]
pub struct Skipped<I: Ids> {
    pub machine: I::Machine,
    pub number: Number,
}

/// How the pass that made a number failed.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    /// Every Container stopped, then a later step failed.
    Failed,
    /// A stop wasn't confirmed: a copy may still run.
    MayRun,
}

/// A pass under way: the number it passes stays Held until it ends.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "")]
pub struct Passing<I: Ids> {
    pub held: Held<I>,
    pub pass: Pass<I>,
}

/// A request to pass the number `number` on.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "")]
pub struct Pass<I: Ids> {
    pub number: Number,
    pub to: To<I>,
    pub run: I::Run,
    /// The successor's Volumes, one for each the number holds, in its order; a pass to
    /// none names none. A point is the one a signed version names for a Volume whose data
    /// isn't this Server's own, as a go-back names the old Volume at its point; `None`
    /// takes the point this pass fixes, or for a pass to another Server, the one it holds.
    pub volumes: Vec<Mount<I>>,
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "", rename_all = "snake_case")]
pub enum To<I: Ids> {
    Itself,
    Machine(I::Machine),
    /// A Retire, a Delete or a Leave: nothing holds the next number.
    Nobody,
}

/// A number passed on, final for this Machine until a take brings the Baton back.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "")]
pub struct Passed<I: Ids> {
    pub number: Number,
    pub branch: Option<I::Branch>,
    pub run: I::Run,
    /// `None` for a pass to none.
    pub successor: Option<I::Machine>,
    /// The successor's Volumes, at the points it starts from.
    pub volumes: Vec<Mount<I>>,
    pub skipped: Vec<Skipped<I>>,
}

impl<I: Ids> Passed<I> {
    /// What the successor takes with, which the giver MACs. `None` for a pass to none.
    #[must_use]
    pub fn receipt(&self) -> Option<Receipt<I>> {
        Some(Receipt {
            number: self.number,
            branch: self.branch.clone(),
            run: self.run.clone(),
            successor: self.successor.clone()?,
            volumes: self.volumes.clone(),
            skipped: self.skipped.clone(),
        })
    }
}

/// A giver's word that it passed `number` to `successor`. Carried by the runner, so the
/// successor never reaches the giver.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "")]
pub struct Receipt<I: Ids> {
    pub number: Number,
    pub branch: Option<I::Branch>,
    pub run: I::Run,
    pub successor: I::Machine,
    pub volumes: Vec<Mount<I>>,
    pub skipped: Vec<Skipped<I>>,
}

/// A person's signed yes to go past a holder that can't answer, as the target reads it once
/// its signature checked.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "")]
pub struct Confirmation<I: Ids> {
    /// The confirmation's digest, which names the branch it begins.
    pub branch: I::Branch,
    pub target: I::Machine,
    pub skipped: Skipped<I>,
    pub volumes: Vec<Mount<I>>,
}

/// Why a Machine may take a Baton.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "", rename_all = "snake_case")]
pub enum Proof<I: Ids> {
    Receipt(Receipt<I>),
    Confirmation(Confirmation<I>),
    /// The Service's first start here: each Volume it mounts, as this Machine finds it.
    Genesis(Vec<(I::Volume, Fresh)>),
}

/// What a Machine finds of a Volume a genesis names.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fresh {
    /// Its first Create here, of a birth tagged new.
    FirstCreate,
    /// Ready here and named by no Held record.
    Unnamed,
    /// Anything else: named by a Held record, not Ready, or not here.
    Taken,
}
