//! One founder, one Waypost writer and one concurrent LocalMachineStore::open.
//! Model the durable steps of machine::waypost::{bind, run, serve}. SQLite can
//! expose an unreadable file before Node::bind_managed commits the initial
//! batch. Replaying that batch for the same owner is idempotent. Only a stopped
//! node can lose files here. A later withdrawal gives Checkpoint::verify a
//! valid but stale prefix to reject.

use super::{Checker, Model, Narrated, Property, Variant, harness};

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Journal {
    #[default]
    Missing,
    Creating,
    Empty,
    Initial,
    Withdrawn,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Node {
    #[default]
    Starting,
    Bound,
    Serving,
    Down,
    Refused,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Reader {
    #[default]
    Pending,
    Waiting(Journal),
    SawInitial,
    SawWithdrawal,
    Fatal,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    node: Node,
    journal: Journal,
    marked: bool,
    reader: Reader,
    crashed_at: Option<Journal>,
    damaged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    OpenStore,
    CreateFile,
    FinishSchema,
    CommitInitial,
    WriteMarker,
    ServeAdmission,
    CheckpointWithdrawal,
    Crash,
    LoseMarker,
    ReplaceJournal(Journal),
    Restart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    FileMeansReady,
    IgnoreCheckpointWithoutMarker,
    ServeBeforeMarker,
}

#[derive(Clone, Copy, Debug, Default)]
struct Startup(Variant<Fault>);

const AVAILABLE: &str = "opening an intact journal never fails during startup";
const PRESERVED: &str = "restart refuses a lost or rolled back journal";
const ADMISSION: &str = "admission requires a marked batch";
const RECOVERED: &str = "a reader waits through an interrupted SQLite create and the node serves";
const STALE: &str = "the checkpoint rejects rollback even without the marker";
const LOST: &str = "the marker alone rejects a missing journal";

impl Reader {
    fn has_checkpoint(self) -> bool {
        matches!(self, Self::SawInitial | Self::SawWithdrawal)
    }
}

impl Model for Startup {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, s: &State, actions: &mut Vec<Action>) {
        use Action::*;
        if s.node == Node::Down {
            actions.push(Restart);
            if s.marked && s.reader.has_checkpoint() {
                actions.push(LoseMarker);
            }
            if !s.damaged && (s.marked || s.reader.has_checkpoint()) {
                actions.extend([
                    ReplaceJournal(Journal::Missing),
                    ReplaceJournal(Journal::Empty),
                ]);
                if s.journal == Journal::Withdrawn {
                    actions.push(ReplaceJournal(Journal::Initial));
                }
            }
            return;
        }
        if s.node == Node::Refused || s.reader == Reader::Fatal {
            return;
        }
        if s.reader == Reader::Pending {
            actions.push(OpenStore);
        }
        if s.crashed_at.is_none() {
            actions.push(Crash);
        }
        match s.node {
            Node::Starting if s.journal == Journal::Missing => actions.push(CreateFile),
            Node::Starting if s.journal == Journal::Creating => actions.push(FinishSchema),
            Node::Starting => actions.push(CommitInitial),
            Node::Bound if !s.marked && self.0.proposal() != Some(Fault::ServeBeforeMarker) => {
                actions.push(WriteMarker)
            }
            Node::Bound => actions.push(ServeAdmission),
            Node::Serving if s.journal == Journal::Initial && s.reader != Reader::Pending => {
                actions.push(CheckpointWithdrawal);
            }
            Node::Serving | Node::Down | Node::Refused => {}
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        use Action::*;
        use Journal::*;
        let mut s = *last;
        match action {
            OpenStore | Restart => {
                // LocalMachineRecord::read_directory runs in both processes.
                let checkpoint = s.reader.has_checkpoint();
                let read = match self.0.proposal() {
                    Some(Fault::FileMeansReady) => s.journal != Missing || checkpoint,
                    Some(Fault::IgnoreCheckpointWithoutMarker) => s.marked,
                    Some(Fault::ServeBeforeMarker) | None => s.marked || checkpoint,
                };
                let (reader, node) = match s.journal {
                    Missing if s.marked => (Reader::Fatal, Node::Refused),
                    _ if !read => (Reader::Waiting(s.journal), Node::Starting),
                    Withdrawn => (Reader::SawWithdrawal, Node::Bound),
                    Initial if s.reader != Reader::SawWithdrawal => {
                        (Reader::SawInitial, Node::Bound)
                    }
                    Missing | Creating | Empty | Initial => (Reader::Fatal, Node::Refused),
                };
                if action == OpenStore {
                    s.reader = reader;
                } else {
                    s.node = node;
                }
            }
            CreateFile => s.journal = Creating,
            FinishSchema => s.journal = Empty,
            CommitInitial => {
                s.journal = Initial;
                s.node = Node::Bound;
            }
            WriteMarker => s.marked = true,
            ServeAdmission => s.node = Node::Serving,
            CheckpointWithdrawal => {
                s.journal = Withdrawn;
                s.reader = Reader::SawWithdrawal;
            }
            Crash => {
                s.crashed_at = Some(s.journal);
                s.node = Node::Down;
            }
            LoseMarker => s.marked = false,
            ReplaceJournal(journal) => {
                s.damaged = true;
                s.journal = journal;
            }
        }
        Some(s)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(AVAILABLE, |_, s: &State| {
                s.damaged || (s.reader != Reader::Fatal && s.node != Node::Refused)
            }),
            Property::always(PRESERVED, |_, s: &State| {
                !s.damaged || matches!(s.node, Node::Down | Node::Refused)
            }),
            Property::always(ADMISSION, |_, s: &State| {
                s.node != Node::Serving
                    || (s.marked && matches!(s.journal, Journal::Initial | Journal::Withdrawn))
            }),
            Property::eventually("an intact first start reaches admission", |_, s: &State| {
                s.damaged || s.node == Node::Serving
            }),
            Property::sometimes(RECOVERED, |_, s: &State| {
                s.crashed_at == Some(Journal::Creating)
                    && s.reader == Reader::Waiting(Journal::Creating)
                    && s.node == Node::Serving
            }),
            Property::sometimes(STALE, |_, s: &State| {
                !s.marked && s.journal == Journal::Initial && s.node == Node::Refused
            }),
            Property::sometimes(LOST, |_, s: &State| {
                s.marked
                    && !s.reader.has_checkpoint()
                    && s.journal == Journal::Missing
                    && s.node == Node::Refused
            }),
        ]
    }
}

impl Narrated for Startup {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .filter_map(|(_, action)| action.map(|a| format!("{a:?}")))
            .collect::<Vec<_>>()
            .join(" -> ")
    }
}

#[test]
fn first_start_survives_an_interrupted_batch_without_resetting_history() {
    let model = Startup::default();
    let checker = harness::check(model);
    println!(
        "startup: {} states, maximum depth {}",
        checker.unique_state_count(),
        checker.max_depth()
    );
    checker.assert_properties();
    for witness in [RECOVERED, STALE, LOST] {
        harness::breaks(model, witness);
    }
    for (fault, property) in [
        (Fault::FileMeansReady, AVAILABLE),
        (Fault::IgnoreCheckpointWithoutMarker, PRESERVED),
        (Fault::ServeBeforeMarker, ADMISSION),
    ] {
        harness::breaks(Startup(Variant::Proposed(fault)), property);
    }
}
