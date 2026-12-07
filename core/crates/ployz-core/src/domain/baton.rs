//! The Baton: the one right to start a stateful Service. Each Machine that held a Service
//! birth's Baton keeps one record of it, which only moves forward: Held, Passing, then
//! Passed or Held again under the next number.

use std::{fmt::Debug, hash::Hash};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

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
    /// A Service as its signed versions name it.
    type Service: Clone + Debug + Eq + Hash + Ord + Serialize + DeserializeOwned;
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

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "", tag = "state", rename_all = "snake_case")]
pub enum Record<I: Ids> {
    Held(Held<I>),
    Passing(Passing<I>),
    Passed(Passed<I>),
}

impl<I: Ids> Record<I> {
    #[must_use]
    pub const fn number(&self) -> Number {
        match self {
            Self::Held(held) => held.number,
            Self::Passing(passing) => passing.held.number,
            Self::Passed(passed) => passed.number,
        }
    }

    #[must_use]
    pub const fn held(&self) -> Option<&Held<I>> {
        match self {
            Self::Held(held) => Some(held),
            Self::Passing(_) | Self::Passed(_) => None,
        }
    }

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
    /// A Container went In on these Volumes since this Server took the Baton.
    #[serde(default)]
    pub served: bool,
    /// The Service whose Container last started under the Baton.
    #[serde(default)]
    pub service: Option<I::Service>,
    /// The Baton came from another Server and nothing started here since, so the first
    /// start must be `service`'s.
    #[serde(default)]
    pub moved: bool,
    /// This line began at a Data Loss Confirmation and no holder of it has admitted a start.
    /// Always written, so a record without it is one an earlier release kept.
    #[serde(default)]
    pub never_started: bool,
}

impl<I: Ids> Held<I> {
    #[must_use]
    pub fn service_container(&self) -> Option<&I::Container> {
        self.started
            .iter()
            .rev()
            .find(|started| started.kind == Kind::Service)
            .map(|started| &started.container)
    }

    #[must_use]
    pub fn names(&self, container: &I::Container) -> bool {
        self.started
            .iter()
            .any(|started| &started.container == container)
    }
}

/// Whether `me`'s own record for a Service closes a listing of `me` at `listed` among the
/// holders a confirmation went past: `me` retired that copy, or holds a later number on a
/// line that already went past it there.
#[must_use]
pub fn past_closed<I: Ids>(own: Option<&Record<I>>, me: &I::Machine, listed: Number) -> bool {
    let (number, skipped, retired) = match own {
        None => return false,
        Some(Record::Held(held)) => (held.number, &held.skipped, false),
        Some(Record::Passing(passing)) => (passing.held.number, &passing.held.skipped, false),
        Some(Record::Passed(passed)) => {
            (passed.number, &passed.skipped, passed.successor.is_none())
        }
    };
    (retired && number >= listed)
        || (number > listed
            && skipped
                .iter()
                .any(|skipped| skipped.machine == *me && skipped.number == listed))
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
    Hook,
}

/// A holder a Data Loss Confirmation went past, and the last number seen there.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "")]
pub struct Skipped<I: Ids> {
    pub machine: I::Machine,
    pub number: Number,
}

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
    #[serde(default)]
    pub signed: bool,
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
    #[serde(default)]
    pub gave: Vec<I::Volume>,
    #[serde(default)]
    pub service: Option<I::Service>,
    #[serde(default)]
    pub signed: bool,
    /// No holder of this line admitted a start before it was passed on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub never_started: bool,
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
            service: self.service.clone(),
            signed: self.signed,
            never_started: self.never_started,
        })
    }
}

/// A giver's word that it passed `number` to `successor`.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "")]
pub struct Receipt<I: Ids> {
    pub number: Number,
    pub branch: Option<I::Branch>,
    pub run: I::Run,
    pub successor: I::Machine,
    pub volumes: Vec<Mount<I>>,
    pub skipped: Vec<Skipped<I>>,
    /// Only this Service's Container may make the first start on `volumes`.
    #[serde(default)]
    pub service: Option<I::Service>,
    /// A person signed the version that starts on `volumes`. Without it the successor
    /// takes back only the exact hand-over it made to the giver, and lands no Mirror.
    #[serde(default)]
    pub signed: bool,
    /// No holder of this line admitted a start before it was passed on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub never_started: bool,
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
    #[serde(default)]
    pub before: Vec<Skipped<I>>,
    #[serde(default)]
    pub handing_to: Option<Skipped<I>>,
    pub volumes: Vec<Mount<I>>,
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(bound = "", rename_all = "snake_case")]
pub enum Proof<I: Ids> {
    Receipt(Receipt<I>),
    Confirmation(Confirmation<I>),
    /// The Service's first start here: each Volume it mounts, as this Machine finds it.
    Genesis(Vec<(I::Volume, Fresh)>),
}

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

/// One stateful Service's life, which its Baton records are kept by. It names no Service
/// and no Server, so a rename or a move keeps it; a Service removed and made again is
/// another.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ServiceBirth {
    pub namespace: crate::Namespace,
    pub made_at: crate::authority::Timestamp,
    pub nonce: crate::BirthNonce,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum MachineIds {}

impl Ids for MachineIds {
    type Machine = crate::MachineId;
    type Volume = crate::VolumeOrigin;
    type Point = crate::SnapshotGuid;
    type Container = crate::ContainerId;
    type Run = crate::DeploymentLogId;
    type Branch = crate::authority::StepDigest;
    type Service = crate::QualifiedService;
}

/// A kept record as stored. A Held record an earlier release wrote has no `never_started`;
/// it counts as never started only while it is still the confirmation's own take, untouched.
///
/// # Errors
/// The record doesn't parse.
pub fn kept_record(json: &str) -> Result<Record<MachineIds>, serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(json)?;
    let lacks = |held: &serde_json::Value| held.get("never_started").is_none();
    let earlier = match value.get("state").and_then(serde_json::Value::as_str) {
        Some("held") => lacks(&value),
        Some("passing") => value.get("held").is_some_and(lacks),
        _ => false,
    };
    let mut record: Record<MachineIds> = serde_json::from_value(value)?;
    let held = match &mut record {
        Record::Held(held) => held,
        Record::Passing(passing) => &mut passing.held,
        Record::Passed(_) => return Ok(record),
    };
    if earlier {
        held.never_started = held
            .branch
            .as_ref()
            .is_some_and(|branch| held.owner == confirmation_run(branch))
            && held.started.is_empty()
            && !held.served;
    }
    Ok(record)
}

/// The run a Data Loss Confirmation's take names as the owner of the number it takes.
#[must_use]
pub fn confirmation_run(digest: &crate::authority::StepDigest) -> crate::DeploymentLogId {
    let digest = digest.to_string();
    crate::DeploymentLogId::parse(format!("confirm-{}", &digest[..16]))
        .expect("a hex run id is valid")
}

/// A Receipt as the runner carries it from the giver to the successor: the giver MACs the
/// Service birth and the receipt with a key derived from the Cluster's Sealing Key, which
/// only the Cluster's Servers hold.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatonReceipt {
    pub birth: ServiceBirth,
    pub receipt: Receipt<MachineIds>,
    /// HMAC-SHA256, 64 lowercase hex digits.
    pub mac: String,
}

impl BatonReceipt {
    /// What the MAC covers.
    /// The birth or receipt doesn't serialize.
    pub fn input(
        birth: &ServiceBirth,
        receipt: &Receipt<MachineIds>,
    ) -> Result<Vec<u8>, serde_json::Error> {
        let mut input = crate::separation::BATON_RECEIPT.to_vec();
        input.extend(serde_json::to_vec(birth)?);
        input.push(b'\n');
        input.extend(serde_json::to_vec(receipt)?);
        Ok(input)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatonHandRequest {
    pub ask: BatonAsk,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum BatonAsk {
    /// To the giver: pass `number`, which `run` holds after the stop, of the Baton naming
    /// `volume` to `to`, whose Volumes start at the points `successor` names. Answers the
    /// receipt; a resend answers the same one.
    Pass {
        volume: crate::VolumeOrigin,
        number: Number,
        to: crate::MachineId,
        run: crate::DeploymentLogId,
        successor: Vec<Mount<MachineIds>>,
        /// A go-back: `to` still holds the Volumes `successor` names, at their points, so
        /// no point is this Server's own newest.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        back: bool,
        /// The successor's new Container as its create carries it, signed version or rule
        /// included. A pass to another Server that isn't a go-back needs it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signed: Option<Box<crate::EnsureContainerRequest>>,
    },
    /// To the successor: take with `receipt`, then land each Volume the receipt names from
    /// this Server's Mirror slot. A resend answers what the first did.
    Take {
        receipt: BatonReceipt,
        lands: Vec<Landing>,
    },
    Confirm {
        step: Box<crate::authority::Signed<crate::authority::ConfirmationStep>>,
    },
    Retire {
        step: Box<crate::authority::Signed<crate::authority::RetireStep>>,
    },
    /// Ask again each holder this Server's passed-over marks on `birth` name, clearing a
    /// mark whose listing ended.
    Recheck { birth: ServiceBirth },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Landing {
    /// The giver's Volume, whose Mirror slot is here.
    pub source: crate::DockerVolumeName,
    pub slot: crate::SlotId,
    pub into: crate::DockerVolumeName,
    pub origin: crate::VolumeOrigin,
    pub point: crate::SnapshotGuid,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum BatonHanded {
    Passed {
        receipt: BatonReceipt,
    },
    Taken {
        number: Number,
    },
    Retired {
        number: Number,
    },
    /// How many passed-over marks still hold after a recheck.
    Rechecked {
        left: usize,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatonStatusRequest {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirrors: Vec<crate::DockerVolumeName>,
}

/// Every Baton record this Machine keeps, one per Service birth.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct BatonStatus {
    pub batons: Vec<KeptBaton>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirrors: Vec<MirroredBaton>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_back: Vec<ServiceBirth>,
    /// The births whose Service Container runs here now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub running: Vec<ServiceBirth>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MirrorBaton {
    pub home: crate::MachineId,
    pub volume: crate::DockerVolumeName,
    pub slot: crate::SlotId,
    pub birth: ServiceBirth,
    pub number: Number,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped<MachineIds>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed: Option<To<MachineIds>>,
    pub point: crate::SnapshotGuid,
    pub origin: crate::VolumeOrigin,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StampedBaton {
    pub baton: MirrorBaton,
    pub mac: BatonMac,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BatonMac(pub [u8; 32]);

impl Serialize for BatonMac {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("{self}"))
    }
}

impl<'de> Deserialize<'de> for BatonMac {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        crate::hex::decode(&value)
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom("a Baton MAC must be 64 lowercase hex digits"))
    }
}

impl std::fmt::Display for BatonMac {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        crate::hex::write(&self.0, formatter)
    }
}

impl StampedBaton {
    pub fn input(baton: &MirrorBaton) -> Result<Vec<u8>, serde_json::Error> {
        let mut input = crate::separation::BATON_STAMP.to_vec();
        input.extend(serde_json::to_vec(baton)?);
        Ok(input)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MirroredBaton {
    pub newest: Option<crate::Snapshot>,
    pub stamped: StampedBaton,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fence: Option<StampedBaton>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::VolumeOrigin>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct KeptBaton {
    pub birth: ServiceBirth,
    pub record: Record<MachineIds>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct SnapshotVolumeRequest {
    pub name: crate::DockerVolumeName,
    pub ask: SnapshotAsk,
}

/// Who asks for a snapshot. Each names its snapshot, so a resend answers the one taken.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum SnapshotAsk {
    /// A person, under a request id the client mints once.
    Manual { request: String },
    /// `service`'s Deploy `deployment`, before its first new Container starts.
    Asked {
        deployment: crate::DeploymentLogId,
        service: crate::ServiceName,
    },
}

/// The snapshot a Server took, or found already taken under the same name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct VolumeSnapshotTaken {
    /// The part after `@`: `manual-<request>` or `asked-<deployment>-<service>`.
    pub snapshot: String,
    pub guid: crate::SnapshotGuid,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MirrorVolumeRequest {
    pub name: crate::DockerVolumeName,
    pub ask: MirrorAsk,
    /// A person's approval of removing the Mirror, which an Operator's stop or forget
    /// needs and a Full caller's doesn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<crate::authority::Signed<crate::authority::MirrorStopStep>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum MirrorAsk {
    /// To the Server that will hold the Mirror: a slot for the Volume `home` writes, made
    /// once per `request`, which the client mints once.
    Start {
        home: crate::MachineId,
        request: String,
    },
    /// To the Mirror's Server: slot `slot` and its copy to the Trash.
    Stop { slot: crate::SlotId },
    /// To the Volume's own Server: a point held for slot `slot` on `to`, and its pull.
    Pull {
        to: crate::MachineId,
        slot: crate::SlotId,
    },
    /// To the Volume's own Server: its holds for slot `slot` on `to` let go, once `to`
    /// answers that it has no such slot.
    Forget {
        to: crate::MachineId,
        slot: crate::SlotId,
    },
    /// To the Volume's own Server: its Mirrors of the Volume.
    List,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum VolumeMirrors {
    Started {
        slot: crate::SlotId,
    },
    /// The start's slot was stopped before; a late start never makes it again.
    Stopped,
    Mirrors {
        mirrors: Vec<VolumeMirror>,
        /// The Volume on its own Server, answered to a list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<VolumeUsage>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        left: Vec<(crate::MachineId, crate::SlotId)>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct VolumeUsage {
    /// The data, as its size limit counts it.
    pub used_bytes: u64,
    /// What its snapshots hold on top.
    pub snapshot_bytes: u64,
    /// What was written since its newest snapshot.
    #[serde(default)]
    pub written_bytes: u64,
    pub limit_bytes: Option<u64>,
    #[serde(default)]
    pub running: Option<String>,
}

pub const MIRROR_PULL_EVERY: std::time::Duration = std::time::Duration::from_secs(15 * 60);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VolumeMirror {
    pub to: crate::MachineId,
    pub slot: crate::SlotId,
    /// The newest whole point the Mirror holds; none until its first pull lands.
    pub newest: Option<crate::Snapshot>,
    pub copying: Option<MirrorCopying>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pulling: Option<crate::SnapshotName>,
    /// Why its last pull failed, until one lands.
    pub failure: Option<String>,
    /// Why the Mirror's Server didn't answer.
    pub silent: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MirrorCopying {
    pub sent: u64,
    pub total: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ListSnapshotsRequest {
    pub name: crate::DockerVolumeName,
}

/// A Volume's snapshots on the Server that writes it, newest first.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct VolumeSnapshots {
    pub snapshots: Vec<ListedSnapshot>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct ListedSnapshot {
    /// The part after `@`, as `volume rollback` takes it.
    pub snapshot: String,
    pub guid: crate::SnapshotGuid,
    pub kind: SnapshotKind,
    pub created_unix_seconds: i64,
    /// What deleting it would free.
    pub used_bytes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotKind {
    /// Once an hour, when the Volume was written since its newest.
    Hourly,
    /// When its Service stopped for a Deploy or a move.
    BeforeDeploy,
    /// Asked for by its Service before a Deploy started new Containers.
    Asked,
    Manual,
}
