//! A person's yes, weighed against the plan and the keys as they stand when its effect
//! runs. One fault has been fixed again and again across Engine and Cloud: a yes checked
//! against a different plan, or at a different moment, than the write it allowed. This
//! model replays each of those fixes and checks them all against one property.
//!
//! The property: **every effect runs the plan a valid yes was given for**. A request that
//! carries a yes writes exactly the plan the person saw when they said yes, and only while
//! the yes still counts: from a person, never an agent; on a Machine, from a key it still
//! accepts when the effect runs. A yes to a plan that changed since asks again, even when the plan now
//! destroys nothing (`Approval::carried`, `ployz_store::trusted`).
//!
//! The actors:
//!
//! - **The asker** is folded into the start: the person saw `Plan::Asked` in an agent's
//!   Proposal and approved it in the dashboard (`decideProposal`,
//!   `dashboard/src/modules/proposals/proposals.server.ts`), so the Proposal's step carries
//!   that plan's digest (`runCall`). `Signer` says whose yes it is: a person's, an agent's
//!   (`approvals:answer` is in `PERSON_ONLY`, so `decideProposal` refuses it), or Cloud's
//!   own. Cloud says its own yes in `writeDecided`
//!   (`dashboard/src/modules/config-store/store-asks.ts`): when the Organization's rules ask
//!   about an agent's write only if it destroys something, and the Store asks about a plan
//!   Cloud's `destroys` reads as destroying nothing, Cloud calls again with the digest the
//!   Store named. A person acting for themselves carries no digest: the Config API ignores
//!   `x-ployz-approval` and runs their call (bbde8c6334), the dashboard confirms in its own
//!   dialog, and no rule asks before a Drain.
//! - **The editor** changes the plan once, at any step before the request ends: a
//!   collaborator edits or discards the draft, a Deployment lands so a retry, a cancel or a
//!   Deploy latest reads another version, every Server leaves, or the drained Server's
//!   preview changes or it leaves the frame (`ApprovalBinding::edits`). With `open_paths`
//!   it also makes the change the code doesn't bind: the cancelled Deployment's runner
//!   claims it (`Plan::Started`).
//! - **The drained Server** changes under the Drain, each once. A user Global lands on it
//!   (`Action::Global`) until the Engine's second read: a Service the Drain's scope chose,
//!   redeployed as a Global, or another Service, which a Full caller's Global spec or a
//!   Deploy racing the Drain puts there. It stops answering Cloud's probes before Cloud's
//!   last compare (`Action::Silent`), so the frame lists it `unanswered` with its rows as
//!   it last reported them. It stops answering the Engine's listing before the Engine's
//!   second read (`Action::Unlisted`). Cloud and the Engine observe it apart (bet 1).
//! - **The remover** revokes the caller's management access on a Machine once
//!   (`Action::Revoke`): a Full caller's `set_device` removes the Device and its slot under
//!   `finish_key_change`, which takes `finish_keys`: the switch, the create lock and the
//!   gate exclusive (`ployzd-core/src/machine/local_machine/management_client.rs`,
//!   `switch.rs`).
//!
//! Each gate is restated by hand from the function it copies, with each shortcut that once
//! skipped the digest comparison as a `Broken` flag that restores it:
//!
//! - An approved Proposal's step (`runCall`) sends the yes into the Store's write in one
//!   call (`writeCall`, with `asks: "every_deploy"`), and Cloud's Config API
//!   (`dashboard/src/routes/api/config/-config.handler.ts`, `handleConfigRequest`) sends
//!   Cloud's own yes on `writeDecided`'s second call (`Store` commands).
//! - The Store weighs the yes inside that write, under the Environment's lock, so the
//!   editor's write lands before or after it and never inside (`Write`, each naming its
//!   gate in `ployz-store`).
//! - A Machine checks the caller's management access, `require_management_access`
//!   (`ployzd-core/src/machine/local_machine.rs`), in `admit_installation`
//!   (`ployzd-core/src/machine/local_machine/turns.rs`). `finish_mutation`,
//!   `finish_shared`, `finish_members`, `finish_keys`, `finish_volume_delete`,
//!   `finish_service` and `finish_create` take the claims `ployz_decide::order` gives first
//!   and check under them (`finish_admitted`, `checked_under`); `finish_installed` checks
//!   when the call arrives and again under each turn its work takes later
//!   (`Installed::service_turn`, `Installed::stop_turn` and `Installed::free_turn`, the
//!   gate shared, or `Installed::exclusive_turn`) (`Command::Machine`). The key change holds
//!   the gate exclusive, so every check under the gate shared sees the keys before it or
//!   after it.
//!
//! Open paths, which `open_paths` adds and the shipped check leaves out: a Cancel's digest
//! binds the Deployment and the review version, which stay put when its runner claims it,
//! so a yes to taking a queued Deployment out of the queue stops one already running
//! (#4555, closed as not planned). No rule asks before a cancel, so no Proposal carries
//! one today.
//!
//! No rule asks a person before a Drain (`decide`'s `NEVER_CONFIRMED`,
//! `dashboard/src/modules/policy/decide.ts`), and `drainPlan` names no effects, so every
//! Drain destroys nothing in its digest's terms: the digest binds its preview, the Services
//! it moves and the ones it leaves. A Drain carries a yes only in an approved Proposal's
//! step (`callCloud`'s `act`, as the dashboard), which `gateOperation` compares exactly and
//! `drainServer` records `approved`, so `stillCovered` runs only that preview. Nothing makes
//! such a Proposal today; the model keeps the path because the code still binds it. A
//! caller outside the dashboard that carries a digest anyway is not weighed at the gate:
//! the row is `approved` only when it matches, and otherwise the Drain runs as one nobody
//! was asked about, as the same call without a digest does.
//!
//! A Drain retires no Global. Up to #4567 it retired each user Global's copy on the drained
//! Server past `last_in`, which counts a crash-looping copy elsewhere In, so it could take
//! the last copy that served. A Full caller still makes a user Global (the Machine API
//! admits a resolved Global spec, `admission.rs`, `Scope::Full`), and Compose did up to
//! v0.1.2-beta.41, so the Drain refuses any user Global on its Server; a system Global it
//! never touches (`DrainScope::includes`). The Engine's refusal is the one that holds: it
//! reads the Server itself, after Cloud's last compare. Cloud's refusal of a Global it
//! reads only refuses earlier, before a yes, so no `Broken` flag removes it; the
//! dashboard's Postgres tests cover it. A Global or a listing lost between the Engine's two
//! reads refuses after services went off: the refusal says so, and the model counts it as
//! no effect, as bet 4 reports a prefix.
//!

use std::fmt::Write as _;

use stateright::{Model, Property};

/// A Store write sent by an approved Proposal's step or Cloud's Config API, each with the
/// gate the Store runs for it inside the write.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Write {
    /// `ployz save`: `review::publish::publish`, then `review::approve` with
    /// `Shipping::Publish`. Nothing staged returns early (`publish.rs`, `publish`'s
    /// nothing-staged return).
    Save,
    /// A Deploy: `deployment::admit`'s `Admit::Deploy`, then `review::approve` with
    /// `Shipping::Deploy`.
    Deploy,
    /// The retry of a Deployment that ships: `deployment::admit`'s `Admit::Retry` with
    /// `retry_review`'s `Asked::Retry`, then `review::approve_retry`.
    Retry,
    /// The retry of a removal Deployment: `admit`'s `Asked::Removal` arm
    /// (`deployment/admit.rs`), `removal::ask_taking_off`, `approve_shut_down`.
    RemovalRetry,
    /// A shutdown: `removal::shut_down` (`removal/due.rs`), `ask_taking_off`,
    /// `approve_shut_down`.
    ShutDown,
    /// An Environment's removal: `removal::remove`, then `removal::gate`
    /// (`removal/mod.rs`).
    Remove,
    /// Cancelling a Deployment in flight: `removal::cancel`, then `review::approve_cancel`
    /// when the caller carries a yes.
    Cancel,
    /// A Sync: `review::move_asks` before it writes, `approve_move` after, in one
    /// transaction (`branch/sync.rs`).
    Move,
    /// A Deploy of the latest commit of named Services: `admit`'s `Admit::Latest`
    /// (`deployment/admit.rs`, `latest`), then `review::approve_latest`, which binds the
    /// Services and the review version.
    Latest,
}

impl Write {
    /// Whether Cloud says its own yes to this write: `writeDecided` resends only a write
    /// whose rule asks when it destroys something, `decide`'s `agent:destroys`, which
    /// covers no cancel or Sync. A Deploy latest destroys nothing, so the Store never asks.
    const fn cloud_resends(self) -> bool {
        matches!(
            self,
            Self::Save
                | Self::Deploy
                | Self::Retry
                | Self::RemovalRetry
                | Self::ShutDown
                | Self::Remove
        )
    }
}

/// How a Machine runs a management client's change.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Route {
    /// `finish_admitted` (`finish_mutation`, `finish_shared`, `finish_service`,
    /// `finish_create`): the claims first, then `admit_installation` checks the caller's
    /// access under them.
    Turned,
    /// `finish_installed`: `admit_installation` checks the caller's access when the call
    /// arrives, and the work itself takes `Installed::service_turn` after its drain,
    /// `Installed::free_turn` for a Container Docker no longer has, or
    /// `Installed::stop_turn` for the stop of a copy out of routing (the gate shared), and
    /// each checks the caller again under it: `ContainerStep::StopThenRemove`,
    /// `ContainerStep::Remove` and `stop_out_of_rotation`'s stop
    /// (`ployzd-core/src/machine/local_machine/container.rs`), and each
    /// `Installed::exclusive_turn` in `private_access.rs` and `ingress_doors.rs`.
    Installed,
    /// `forget` (`departure.rs`): `admit_removal` checks the approval against the keys this
    /// Machine trusts when the call arrives, and again under `finish_members`' claims.
    Forget,
}

/// What the executor sends.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Command {
    Store(Write),
    /// A Drain in an approved Proposal's step: `callCloud`'s `act` calls `drainServer`
    /// (`modules/operations/operations.server.ts`), which runs `gateOperation` and records
    /// the plan's digest, `approved` when the yes names it; `executeDrainOnce`
    /// (`modules/machines/server-drain.server.ts`) runs `stillCovered` against the plan as
    /// it stands then.
    Drain,
    Machine(Route),
}

impl Command {
    const ALL: [Self; 13] = [
        Self::Store(Write::Save),
        Self::Store(Write::Deploy),
        Self::Store(Write::Retry),
        Self::Store(Write::RemovalRetry),
        Self::Store(Write::ShutDown),
        Self::Store(Write::Remove),
        Self::Store(Write::Cancel),
        Self::Store(Write::Move),
        Self::Store(Write::Latest),
        Self::Drain,
        Self::Machine(Route::Turned),
        Self::Machine(Route::Installed),
        Self::Machine(Route::Forget),
    ];

    /// The plans the editor may move this command's plan to, among the ones the code's
    /// digest binds.
    const fn edits(self) -> &'static [Plan] {
        match self {
            Self::Store(Write::Save) => &[Plan::Other, Plan::Harmless, Plan::Discarded],
            Self::Store(Write::Deploy | Write::Retry | Write::Remove) => {
                &[Plan::Other, Plan::Harmless]
            }
            Self::Store(Write::RemovalRetry | Write::ShutDown) => {
                &[Plan::Other, Plan::Harmless, Plan::Forgets]
            }
            Self::Store(Write::Cancel | Write::Move | Write::Latest) => &[Plan::Other],
            // Every Drain plan destroys nothing: `drainPlan` names no effects.
            Self::Drain => &[Plan::Other, Plan::Gone],
            Self::Machine(_) => &[],
        }
    }

    const fn machine(self) -> bool {
        matches!(self, Self::Machine(_))
    }
}

/// A plan, as its digest binds it.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Plan {
    /// What the person saw when they said yes. It destroys something.
    Asked,
    /// An edit since that destroys something else: another draft, another rollback, a
    /// version moved by a Deployment, a source at a newer revision. For a Drain, which
    /// destroys nothing, a preview that moves or leaves other Services.
    Other,
    /// An edit since that destroys nothing, or ships already-Saved State.
    Harmless,
    /// Nothing staged: the draft the yes was given to was discarded, so Working State is
    /// Head again.
    Discarded,
    /// Every Server left, so `deployment::forgettable` answers `Forgotten` and the Store
    /// only forgets what ran. It names the same effects as `Asked`.
    Forgets,
    /// The drained Server left the frame, so `drainPlan` answers null.
    Gone,
    /// The cancelled Deployment's runner claimed it: `Queued` became `Running`, so the
    /// cancel stops it partway instead of taking it out of the queue (`deployment::cancel`).
    /// Head's token counts only Deployments that ended (`history::head`), so the review
    /// version, and with it the digest, stays the asked one's.
    Started,
    Global,
}

impl Plan {
    /// Whether the plan names a destructive effect.
    const fn destroys(self) -> bool {
        match self {
            Self::Asked | Self::Other | Self::Forgets | Self::Started | Self::Global => true,
            Self::Harmless | Self::Discarded | Self::Gone => false,
        }
    }

    /// The digest the code binds for this plan, written as the plan it names.
    /// `approve_shut_down` binds `forgets`; without it, forgetting reads as taking the
    /// same Services off. Nothing binds a Deployment's start.
    const fn digest(self, broken: Broken) -> Self {
        match self {
            Self::Forgets if broken.forget_unbound => Self::Asked,
            Self::Started => Self::Asked,
            Self::Asked
            | Self::Other
            | Self::Harmless
            | Self::Discarded
            | Self::Forgets
            | Self::Gone
            | Self::Global => self,
        }
    }
}

/// Whose yes the request carries.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Signer {
    /// A person approved the Proposal in the dashboard; its step carries the yes.
    Person,
    /// An agent answers the Proposal, echoing the digest it showed.
    Agent,
    /// Cloud itself, on `writeDecided`'s second call, to the digest the Store's ask named.
    Cloud,
}

/// What stays fixed while the request runs.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Facts {
    theirs: bool,
    signer: Signer,
}

impl Facts {
    /// Whether the write asks on every Deploy and retry (`Asks::EveryDeploy`): a
    /// Proposal's step does (`writeCall`), and `writeDecided` resends with `destroys`, as
    /// its first call asked. Before f06d2a6351 a person's yes came from their own `ployz`
    /// through the Config API, which asked as for anyone.
    const fn every(self, broken: Broken) -> bool {
        match self.signer {
            Signer::Person => !broken.cloud_calls_twice,
            Signer::Agent => true,
            Signer::Cloud => false,
        }
    }
}

/// What the Store's gate holds from Cloud (`ployz_store::trusted::Approval`, without
/// `NotRequired`, which carries no yes: Cloud sends it for a write no rule asks about, or
/// in an Organization with no approver).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Approval {
    Required,
    Approved(Plan),
}

impl Approval {
    /// `Approval::carried`.
    const fn carried(self) -> bool {
        matches!(self, Self::Approved(_))
    }
}

/// The Store's ask: `approval_required` with the digest a yes must name.
#[derive(Clone, Copy, Debug)]
struct Ask {
    digest: Plan,
}

/// Why the request ended without an effect.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Why {
    /// `decideProposal` refused an agent's yes: `approvals:answer` is in `PERSON_ONLY`.
    Agent,
    /// The gate asked again for the plan as it stands.
    Asked,
    /// `drainPlan` found no Server to drain when it was asked.
    NoPlan,
    /// `stillCovered` found the Drain changed since its gate.
    Changed,
    /// `drainRefusal`: the frame lists the drained Server `unanswered`, or `stillCovered`
    /// found it gone from the frame.
    Unseen,
    /// `drainRefusal`: the frame shows a user Global on the drained Server.
    Global,
    /// The Engine's `chosen_on` read a user Global on the drained Server.
    EngineGlobal,
    /// The Engine's `chosen_on` got no listing from the drained Server (`Unobservable`).
    Unobservable,
    /// `ManagementRevoked`: no slot accepts the caller's key.
    Revoked,
}

/// The executor's progress.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Exec {
    Ready,
    /// Cloud's first Store call carried no yes, and the Store asked for the digest Cloud
    /// says its own yes to (`writeDecided`), or, for a person's yes before f06d2a6351, the
    /// digest that yes names: its second call carries it.
    Resending,
    /// The Drain's row holds the digest its gate weighed, or the Machine admitted the call,
    /// and its run is still to come.
    Waiting {
        digest: Plan,
    },
    /// `stillCovered` matched the row's digest; the Engine is still to be asked.
    Covered {
        digest: Plan,
    },
    /// The Engine's first read passed and it turned services off; its second read is still
    /// to come.
    Off,
    Ran,
    /// Refused, `waited` once admitted, at the run.
    Refused {
        why: Why,
        waited: bool,
    },
}

/// The effect a request wrote.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Wrote {
    plan: Plan,
    /// The yes behind it counts: a person's, Cloud's own, or a Device's key the Machine
    /// still accepts.
    valid: bool,
    /// A yes stood behind it. Cloud's first call carries none, so what it writes is a
    /// write no one said yes to, outside the property.
    yes: bool,
}

/// The Drain step a change to the drained Server landed before.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Before {
    /// Cloud's gate, which reads the frame when the request arrives.
    Gate,
    /// Cloud's last compare, `stillCovered`.
    Compare,
    /// The Engine's first read, before it turns services off.
    Read,
    /// The Engine's second read, after services went off.
    Reread,
}

/// A user Global on the drained Server.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Landed {
    /// It is a Service the Drain's scope chose, redeployed as a Global. Cloud saves the
    /// scope at the request, so any other Service that lands later is outside it.
    chosen: bool,
    before: Before,
}

/// What Cloud's `drainPlan` reads of the drained Server.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Seen {
    plan: Plan,
    /// A user Global runs there.
    global: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    facts: Facts,
    /// The plan as it stands.
    live: Plan,
    /// The editor made its one change.
    edited: bool,
    /// The Machine accepts the caller's key.
    trusted: bool,
    /// The Drain's step died once before its effect, and Inngest ran it again.
    crashed: bool,
    global: Option<Landed>,
    /// The drained Server stopped answering Cloud's probes; what Cloud read of it last.
    silent: Option<Seen>,
    /// The drained Server stopped answering the Engine's listing.
    unlisted: bool,
    /// The Engine turned the drained Server's services off.
    off: bool,
    exec: Exec,
    wrote: Option<Wrote>,
}

impl State {
    const fn over(&self) -> bool {
        matches!(self.exec, Exec::Ran | Exec::Refused { .. })
    }

    /// Cloud compared the Drain's plan for the last time.
    const fn compared(&self) -> bool {
        matches!(self.exec, Exec::Covered { .. } | Exec::Off | Exec::Ran)
    }

    /// The Drain step a change to the drained Server lands before now; none once the
    /// Engine's second read passed.
    const fn window(&self) -> Option<Before> {
        match self.exec {
            Exec::Ready => Some(Before::Gate),
            Exec::Resending | Exec::Waiting { .. } => Some(Before::Compare),
            Exec::Covered { .. } => Some(Before::Read),
            Exec::Off => Some(Before::Reread),
            Exec::Ran | Exec::Refused { .. } => None,
        }
    }

    fn refuse(&mut self, why: Why) {
        let waited = matches!(self.exec, Exec::Waiting { .. } | Exec::Resending);
        self.exec = Exec::Refused { why, waited };
    }
}

/// A guard taken out, to replay the code before the commit that added it.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Broken {
    /// f06d2a6351: Cloud's first Store call carries no yes, and only after an ask naming
    /// the yes's digest does a second call carry it.
    cloud_calls_twice: bool,
    /// f06d2a6351: `review::approve`'s shortcut for a Save or Deploy that destroys nothing
    /// lets it through without weighing a carried yes.
    approve_skips_yes: bool,
    /// 0f29e0d3f3: a Save with nothing staged returns before any gate.
    empty_save_skips_yes: bool,
    /// 0f29e0d3f3: `approve_shut_down` binds no `forgets`.
    forget_unbound: bool,
    /// 0f29e0d3f3: `removal::cancel` weighs only someone else's Deployment that ships.
    cancel_skips_unless_theirs: bool,
    /// 8836d08f2f: `approve_retry`'s shortcut for a retry that asks nothing and destroys
    /// nothing.
    retry_skips_yes: bool,
    /// 8836d08f2f: `shut_down` and `admit`'s removal retry ask nothing when the Store only
    /// forgets.
    forget_skips_yes: bool,
    /// 8836d08f2f: `approve_shut_down`'s shortcut for nothing left to take off.
    shutdown_skips_yes: bool,
    /// 8836d08f2f: `removal::gate`'s shortcut for a removal that destroys nothing.
    remove_skips_yes: bool,
    /// 8836d08f2f: `approve_cancel` returned without weighing a carried yes.
    cancel_skips_yes: bool,
    /// 8836d08f2f: `move_asks` answered nothing without weighing a carried yes.
    move_skips_yes: bool,
    /// 1c93248b9b: an agent's yes counts as a person's, as the Config API took one then.
    /// Now the Config API reads no yes, and `decideProposal` refuses an agent's.
    agent_yes_unrefused: bool,
    /// 1c93248b9b: `gateOperation` lets a plan with no effects through before it compares a
    /// carried digest.
    gate_skips_yes: bool,
    /// 1c93248b9b: `stillCovered` covers any Drain that destroys nothing, yes or not.
    drain_runs_harmless: bool,
    /// bad55e1aed: `stillCovered` covers a Drain whose Server left the frame, yes or not.
    drain_runs_gone: bool,
    /// 273b77fabc: a turn runs what its call's arrival admitted, without checking the
    /// caller again.
    turn_trusts_arrival: bool,
    /// #4558: the work `finish_installed` admitted takes its turn after its drain (then
    /// `exclusive_turn`, now `service_turn`) and runs without checking the caller again
    /// under it.
    installed_trusts_arrival: bool,
    forget_trusts_arrival: bool,
    forget_unsigned: bool,
    /// #4567: the Engine drained a Server running a user Global, retiring it, as `main` did
    /// before. Cloud's refusal still holds for one it reads.
    engine_skips_globals: bool,
    /// #4567 before its fourth round: `chosen_on` looked for a Global only among the
    /// Services the Drain's scope chose.
    engine_global_scoped: bool,
    /// A guard, not a past bug: `chosen_on` refuses a Server whose listing didn't answer
    /// (`observed`). Set, it reads that Server as running nothing.
    engine_reads_unlisted_empty: bool,
    /// #4567 before its fourth round: `drainPlan` read a Server the frame lists
    /// `unanswered` from the rows it last reported.
    cloud_reads_unanswered: bool,
}

#[derive(Clone, Copy, Debug)]
struct ApprovalBinding {
    command: Command,
    broken: Broken,
    /// The change the shipped code lets through: a Cancel's Deployment starts. It breaks the
    /// property; see the module doc.
    open_paths: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    /// The editor moves the plan.
    Edit(Plan),
    /// A user Global lands on the drained Server, a Service the Drain's scope chose or not.
    Global { chosen: bool },
    /// The drained Server stops answering Cloud's probes.
    Silent,
    /// The drained Server stops answering the Engine's listing.
    Unlisted,
    /// The remover revokes the caller's management access.
    Revoke,
    /// The executor sends its request.
    Send,
    /// Cloud's second Store call, with the yes (before f06d2a6351).
    Resend,
    /// The Drain's `executeDrainOnce` up to `stillCovered`, or the Machine's admitted turn.
    Run,
    /// The Drain's step dies before the Engine is asked; Inngest runs it again from the top.
    Crash,
    /// `executeDrainOnce` calls `drainMachine` with the Services in scope; its `preflight`
    /// reads the drained Server through `chosen_on`, then turns services off.
    Engine,
    /// `preflight` reads the drained Server through `chosen_on` again, and the Engine drains
    /// and answers.
    Reread,
}

impl ApprovalBinding {
    /// The plans the editor may move the plan to from `state`.
    const fn edits(&self, state: &State) -> &'static [Plan] {
        match (self.command, state.exec) {
            (Command::Store(Write::Cancel), _) if self.open_paths => &[Plan::Other, Plan::Started],
            (Command::Drain, _) if state.compared() => &[],
            (command, _) => command.edits(),
        }
    }

    /// What may change on the drained Server from `state`: a user Global lands there until
    /// the Engine's second read, it stops answering Cloud's probes until Cloud's last
    /// compare, and it stops answering the Engine's listing until that second read.
    fn server_changes(&self, state: &State, actions: &mut Vec<Action>) {
        if self.command != Command::Drain {
            return;
        }
        let Some(window) = state.window() else {
            return;
        };
        if state.global.is_none() {
            actions.push(Action::Global { chosen: true });
            actions.push(Action::Global { chosen: false });
        }
        if state.silent.is_none() && matches!(window, Before::Gate | Before::Compare) {
            actions.push(Action::Silent);
        }
        if !state.unlisted {
            actions.push(Action::Unlisted);
        }
    }

    /// `Gate::ask`'s comparison.
    fn require(digest: Plan, approval: Approval) -> Result<(), Ask> {
        match approval {
            Approval::Approved(yes) if yes == digest => Ok(()),
            Approval::Approved(_) | Approval::Required => Err(Ask { digest }),
        }
    }

    /// `review::approve` for a Save (`deploy` false) or a Deploy.
    fn approve(
        &self,
        facts: Facts,
        plan: Plan,
        approval: Approval,
        deploy: bool,
    ) -> Result<(), Ask> {
        let every_deploy = deploy && facts.every(self.broken);
        let weighs = approval.carried() && !self.broken.approve_skips_yes;
        if !every_deploy && !weighs && !plan.destroys() {
            return Ok(());
        }
        Self::require(plan.digest(self.broken), approval)
    }

    /// The Store's gate for `write` on `plan`, inside the write.
    fn store_gate(
        &self,
        write: Write,
        facts: Facts,
        plan: Plan,
        approval: Approval,
    ) -> Result<(), Ask> {
        let broken = self.broken;
        let carried = approval.carried();
        let digest = plan.digest(broken);
        let destroys = plan.destroys();
        let every = facts.every(broken);
        match write {
            Write::Save if plan == Plan::Discarded => {
                if carried && !broken.empty_save_skips_yes {
                    self.approve(facts, plan, approval, false)?;
                }
                Ok(())
            }
            Write::Save => self.approve(facts, plan, approval, false),
            Write::Deploy => self.approve(facts, plan, approval, true),
            Write::Retry => {
                if !every && !destroys && !(carried && !broken.retry_skips_yes) {
                    return Ok(());
                }
                Self::require(digest, approval)
            }
            Write::RemovalRetry | Write::ShutDown => {
                let asks = write == Write::RemovalRetry && every;
                let forget = plan == Plan::Forgets;
                if forget && !asks && !(carried && !broken.forget_skips_yes) {
                    return Ok(());
                }
                if !destroys && !every && !(carried && !broken.shutdown_skips_yes) {
                    return Ok(());
                }
                Self::require(digest, approval)
            }
            Write::Remove => {
                if !destroys && !(carried && !broken.remove_skips_yes) {
                    return Ok(());
                }
                match approval {
                    Approval::Approved(yes) if yes == digest => Ok(()),
                    Approval::Approved(_) | Approval::Required => Err(Ask { digest }),
                }
            }
            Write::Cancel => {
                if !facts.theirs && !(carried && !broken.cancel_skips_unless_theirs) {
                    return Ok(());
                }
                if !(carried && !broken.cancel_skips_yes) {
                    return Ok(());
                }
                Self::require(digest, approval)
            }
            Write::Move => {
                if !(carried && !broken.move_skips_yes) {
                    return Ok(());
                }
                Self::require(digest, approval)
            }
            Write::Latest => {
                if !every && !carried {
                    return Ok(());
                }
                Self::require(digest, approval)
            }
        }
    }

    fn valid(&self, state: &State) -> bool {
        match self.command {
            Command::Store(_) | Command::Drain => state.facts.signer != Signer::Agent,
            Command::Machine(_) => state.trusted,
        }
    }

    /// The effect runs on the plan as it stands; `yes` when a yes stood behind the call.
    fn run(&self, state: &mut State, yes: bool) {
        state.wrote = Some(Wrote {
            plan: state.live,
            valid: self.valid(state),
            yes,
        });
        state.exec = Exec::Ran;
    }

    /// The Store write or writes a yes is sent in: an approved Proposal's step
    /// (`runCall`, `writeCall`), one call carrying the yes, or `handleConfigRequest`'s
    /// `writeDecided`, whose first call carries none and whose second carries Cloud's own.
    fn send_store(&self, state: &mut State, write: Write) {
        let broken = self.broken;
        // `decideProposal` takes `approvals:answer`, which `PERSON_ONLY` keeps from an agent.
        if state.facts.signer == Signer::Agent && !broken.agent_yes_unrefused {
            state.refuse(Why::Agent);
            return;
        }
        let first = if state.facts.signer == Signer::Cloud || broken.cloud_calls_twice {
            Approval::Required
        } else {
            Approval::Approved(Plan::Asked)
        };
        match self.store_gate(write, state.facts, state.live, first) {
            Ok(()) => self.run(state, state.facts.signer != Signer::Cloud),
            Err(_) if first.carried() => state.refuse(Why::Asked),
            // `writeDecided`: Cloud reads the asked plan as destroying nothing a person must
            // see, so it calls again with that digest (and before f06d2a6351, `named ===
            // asked`). A plan that moved on destroys something else, which asks a person.
            Err(ask) if ask.digest == Plan::Asked => state.exec = Exec::Resending,
            Err(_) => state.refuse(Why::Asked),
        }
    }

    /// What Cloud's `drainPlan` reads of the drained Server, or none when the frame lists it
    /// `unanswered`, which `drainRefusal` refuses. Under Broken, an unanswered Server reads
    /// as it last reported.
    fn cloud_reads(&self, state: &State) -> Option<Seen> {
        match state.silent {
            Some(seen) if self.broken.cloud_reads_unanswered => Some(seen),
            Some(_) => None,
            None => Some(Seen {
                plan: state.live,
                global: state.global.is_some(),
            }),
        }
    }

    /// `drainServer`'s `planDrain`, `drainRefusal` and `gateOperation`, then the row it
    /// records.
    fn send_drain(&self, state: &mut State) {
        let Some(seen) = self.cloud_reads(state) else {
            state.refuse(Why::Unseen);
            return;
        };
        let plan = seen.plan;
        if plan == Plan::Gone {
            state.refuse(Why::NoPlan);
            return;
        }
        if seen.global {
            state.refuse(Why::Global);
            return;
        }
        let agent = state.facts.signer == Signer::Agent;
        let digest = plan.digest(self.broken);
        // Before 1c93248b9b a plan with no effects passed before anything else, and
        // `drainPlan` names none.
        let admitted = self.broken.gate_skips_yes || (!agent && digest == Plan::Asked);
        match (admitted, agent) {
            (true, _) => state.exec = Exec::Waiting { digest },
            (false, true) => state.refuse(Why::Agent),
            (false, false) => state.refuse(Why::Asked),
        }
    }

    /// `executeDrainOnce`'s `stillCovered`, for a Drain a person said yes to. Covered, it
    /// waits for the Engine call.
    fn run_drain(&self, state: &mut State, digest: Plan) {
        let broken = self.broken;
        let Some(seen) = self.cloud_reads(state) else {
            state.refuse(Why::Unseen);
            return;
        };
        let present = seen.plan != Plan::Gone;
        if !present && !broken.drain_runs_harmless && !broken.drain_runs_gone {
            state.refuse(Why::Unseen);
            return;
        }
        if present && seen.global {
            state.refuse(Why::Global);
            return;
        }
        let matches = present && seen.plan.digest(broken) == digest;
        // `drainPlan` names no effects, so covering a plan with no effects whether or not
        // its row is `approved` covers every Drain; before bad55e1aed, `plan === null`
        // covered one whose Server left the frame.
        let covered = broken.drain_runs_harmless || (broken.drain_runs_gone && !present) || matches;
        if covered {
            state.exec = Exec::Covered { digest };
        } else {
            state.refuse(Why::Changed);
        }
    }

    /// `preflight`'s `chosen_on`: it refuses a drained Server whose listing didn't answer,
    /// and one running a user Global, whatever the scope chose. The first read comes before
    /// services go off, the second (`second`) after. A Server Cloud's frame lost may still
    /// be one the Engine sees, so the Engine drains it too.
    fn engine_read(&self, state: &mut State, second: bool) {
        let broken = self.broken;
        if state.unlisted && !broken.engine_reads_unlisted_empty {
            state.refuse(Why::Unobservable);
            return;
        }
        let seen = !state.unlisted
            && state
                .global
                .is_some_and(|global| global.chosen || !broken.engine_global_scoped);
        if seen && !broken.engine_skips_globals {
            state.refuse(Why::EngineGlobal);
            return;
        }
        if !second {
            state.off = true;
            state.exec = Exec::Off;
            return;
        }
        let plan = if state.global.is_some() {
            Plan::Global
        } else {
            state.live
        };
        state.wrote = Some(Wrote {
            plan,
            valid: self.valid(state),
            yes: true,
        });
        state.exec = Exec::Ran;
    }
}

impl Model for ApprovalBinding {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let theirs: &[bool] = match self.command {
            Command::Store(Write::Cancel) => &[true, false],
            Command::Store(_) | Command::Drain | Command::Machine(_) => &[true],
        };
        let signers: &[Signer] = match self.command {
            Command::Machine(_) => &[Signer::Person],
            Command::Store(write) if write.cloud_resends() => {
                &[Signer::Person, Signer::Agent, Signer::Cloud]
            }
            Command::Store(_) | Command::Drain => &[Signer::Person, Signer::Agent],
        };
        let mut states = Vec::new();
        for &theirs in theirs {
            for &signer in signers {
                states.push(State {
                    facts: Facts { theirs, signer },
                    live: Plan::Asked,
                    edited: false,
                    trusted: true,
                    crashed: false,
                    global: None,
                    silent: None,
                    unlisted: false,
                    off: false,
                    exec: Exec::Ready,
                    wrote: None,
                });
            }
        }
        states
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.over() {
            return;
        }
        if !state.edited {
            actions.extend(self.edits(state).iter().map(|plan| Action::Edit(*plan)));
        }
        self.server_changes(state, actions);
        if self.command.machine() && state.trusted {
            actions.push(Action::Revoke);
        }
        match state.exec {
            Exec::Ready => actions.push(Action::Send),
            Exec::Resending => actions.push(Action::Resend),
            Exec::Waiting { .. } => {
                actions.push(Action::Run);
                if self.command == Command::Drain && !state.crashed {
                    actions.push(Action::Crash);
                }
            }
            Exec::Covered { .. } => {
                actions.push(Action::Engine);
                if !state.crashed {
                    actions.push(Action::Crash);
                }
            }
            Exec::Off => actions.push(Action::Reread),
            Exec::Ran | Exec::Refused { .. } => {}
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Edit(plan) => {
                state.live = plan;
                state.edited = true;
            }
            Action::Global { chosen } => {
                state.global = Some(Landed {
                    chosen,
                    before: state.window()?,
                });
            }
            Action::Silent => {
                state.silent = Some(Seen {
                    plan: state.live,
                    global: state.global.is_some(),
                });
            }
            Action::Unlisted => state.unlisted = true,
            Action::Revoke => state.trusted = false,
            Action::Send => match self.command {
                Command::Store(write) => self.send_store(&mut state, write),
                Command::Drain => self.send_drain(&mut state),
                Command::Machine(route)
                    if state.trusted || (route == Route::Forget && self.broken.forget_unsigned) =>
                {
                    state.exec = Exec::Waiting {
                        digest: Plan::Asked,
                    };
                }
                Command::Machine(_) => state.refuse(Why::Revoked),
            },
            Action::Resend => {
                let Command::Store(write) = self.command else {
                    return None;
                };
                match self.store_gate(
                    write,
                    state.facts,
                    state.live,
                    Approval::Approved(Plan::Asked),
                ) {
                    Ok(()) => self.run(&mut state, true),
                    Err(_) => state.refuse(Why::Asked),
                }
            }
            Action::Run => {
                let Exec::Waiting { digest } = state.exec else {
                    return None;
                };
                match self.command {
                    Command::Drain => self.run_drain(&mut state, digest),
                    Command::Machine(Route::Turned)
                        if !state.trusted && !self.broken.turn_trusts_arrival =>
                    {
                        state.refuse(Why::Revoked);
                    }
                    Command::Machine(Route::Installed)
                        if !state.trusted && !self.broken.installed_trusts_arrival =>
                    {
                        state.refuse(Why::Revoked);
                    }
                    Command::Machine(Route::Forget)
                        if !state.trusted
                            && !self.broken.forget_trusts_arrival
                            && !self.broken.forget_unsigned =>
                    {
                        state.refuse(Why::Revoked);
                    }
                    Command::Machine(_) | Command::Store(_) => self.run(&mut state, true),
                }
            }
            Action::Crash => {
                let (Exec::Waiting { digest } | Exec::Covered { digest }) = state.exec else {
                    return None;
                };
                state.exec = Exec::Waiting { digest };
                state.crashed = true;
                // What changed during the dead attempt lands before the retry's compare.
                if let Some(global) = &mut state.global
                    && global.before == Before::Read
                {
                    global.before = Before::Compare;
                }
            }
            Action::Engine => self.engine_read(&mut state, false),
            Action::Reread => self.engine_read(&mut state, true),
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(BOUND, |_, state: &State| {
                state
                    .wrote
                    .is_none_or(|wrote| !wrote.yes || (wrote.plan == Plan::Asked && wrote.valid))
            }),
            Property::sometimes(YES_RUNS, |_, state: &State| {
                state.wrote
                    == Some(Wrote {
                        plan: Plan::Asked,
                        valid: true,
                        yes: true,
                    })
            }),
        ];
        match self.command {
            Command::Store(write) => {
                if write.cloud_resends() {
                    properties.push(Property::sometimes(CLOUD_YES_RUNS, |_, state: &State| {
                        state.facts.signer == Signer::Cloud
                            && state.wrote
                                == Some(Wrote {
                                    plan: Plan::Asked,
                                    valid: true,
                                    yes: true,
                                })
                    }));
                }
                properties.push(Property::sometimes(EDIT_ASKS, |_, state: &State| {
                    matches!(
                        state.exec,
                        Exec::Refused {
                            why: Why::Asked,
                            ..
                        }
                    ) && state.live != Plan::Asked
                }));
                properties.push(Property::sometimes(AGENT_REFUSED, |_, state: &State| {
                    matches!(
                        state.exec,
                        Exec::Refused {
                            why: Why::Agent,
                            ..
                        }
                    )
                }));
            }
            Command::Drain => {
                properties.push(Property::sometimes(EDIT_ASKS, |_, state: &State| {
                    matches!(
                        state.exec,
                        Exec::Refused {
                            why: Why::Asked,
                            ..
                        }
                    ) && state.live != Plan::Asked
                }));
                properties.push(Property::sometimes(DRAIN_CHANGED, |_, state: &State| {
                    matches!(
                        state.exec,
                        Exec::Refused {
                            why: Why::Changed,
                            ..
                        }
                    )
                }));
                properties.push(Property::sometimes(AGENT_REFUSED, |_, state: &State| {
                    matches!(
                        state.exec,
                        Exec::Refused {
                            why: Why::Agent,
                            ..
                        }
                    )
                }));
                properties.push(Property::sometimes(DRAIN_RETRIED, |_, state: &State| {
                    state.crashed && state.wrote.is_some()
                }));
                properties.push(Property::sometimes(
                    CLOUD_REFUSES_GLOBAL,
                    |_, state: &State| {
                        matches!(
                            state.exec,
                            Exec::Refused {
                                why: Why::Global,
                                ..
                            }
                        )
                    },
                ));
                properties.push(Property::sometimes(
                    ENGINE_REFUSES_UNCHOSEN,
                    |_, state: &State| {
                        state.global.is_some_and(|global| {
                            !global.chosen && matches!(global.before, Before::Read | Before::Reread)
                        }) && matches!(
                            state.exec,
                            Exec::Refused {
                                why: Why::EngineGlobal,
                                ..
                            }
                        )
                    },
                ));
                properties.push(Property::sometimes(UNLISTED_REFUSES, |_, state: &State| {
                    state.global.is_some()
                        && matches!(
                            state.exec,
                            Exec::Refused {
                                why: Why::Unobservable,
                                ..
                            }
                        )
                }));
                properties.push(Property::sometimes(OFF_REFUSED, |_, state: &State| {
                    state.off
                        && matches!(
                            state.exec,
                            Exec::Refused {
                                why: Why::EngineGlobal | Why::Unobservable,
                                ..
                            }
                        )
                }));
                properties.push(Property::sometimes(
                    UNANSWERED_REFUSES,
                    |_, state: &State| {
                        state.silent
                            == Some(Seen {
                                plan: Plan::Asked,
                                global: false,
                            })
                            && state.live != Plan::Asked
                            && matches!(
                                state.exec,
                                Exec::Refused {
                                    why: Why::Unseen,
                                    ..
                                }
                            )
                    },
                ));
            }
            Command::Machine(_) => {
                properties.push(Property::sometimes(
                    REVOKED_UNDER_TURN,
                    |_, state: &State| {
                        state.exec
                            == Exec::Refused {
                                why: Why::Revoked,
                                waited: true,
                            }
                    },
                ));
            }
        }
        properties
    }
}

const BOUND: &str = "every effect runs the plan a valid yes was given for";
const YES_RUNS: &str = "a yes runs the plan it was given for";
const EDIT_ASKS: &str = "a plan changed since the ask asks again";
const CLOUD_YES_RUNS: &str = "Cloud's own yes runs the plan the Store asked about";
const AGENT_REFUSED: &str = "an agent's yes is refused";
const DRAIN_CHANGED: &str = "a Drain whose plan changed after its gate is refused when it runs";
const DRAIN_RETRIED: &str = "a Drain runs after Inngest ran its step again";
const REVOKED_UNDER_TURN: &str = "a key revoked while its call waited is refused under the turn";
const CLOUD_REFUSES_GLOBAL: &str =
    "a user Global Cloud reads on the drained Server refuses the Drain before the Engine";
const ENGINE_REFUSES_UNCHOSEN: &str = "a user Global the Drain's scope left out, landed after \
     Cloud's compare, refuses the Drain at the Engine";
const UNLISTED_REFUSES: &str =
    "a Server the Engine can't list refuses the Drain, though a Global runs there";
const OFF_REFUSED: &str = "a Global or a lost listing at the Engine's second read refuses the \
     Drain with services off";
const UNANSWERED_REFUSES: &str = "a Server that stopped answering Cloud refuses the Drain, \
     though its last rows match the yes";

/// `path` under `model` in the code's words: each step, and what stands once it ran.
fn story(model: &ApprovalBinding, path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = match led_by {
            None if model.command == Command::Machine(Route::Forget) => {
                "start: Machine(Forget), Cloud's Forget carrying a person's approval, its signer's key trusted by the Machine".to_owned()
            }
            None if model.command.machine() => format!(
                "start: {:?}, a Device's call, its key accepted by the Machine",
                model.command
            ),
            None => format!(
                "start: {:?}, {}{}",
                model.command,
                match state.facts.signer {
                    Signer::Person => "a person approved the Proposal, whose step carries the yes",
                    Signer::Agent => "an agent answers the Proposal with a yes",
                    Signer::Cloud => {
                        "an agent's write that asks only when it destroys something, Cloud's own yes to come"
                    }
                },
                if state.facts.theirs {
                    ""
                } else {
                    ", the Deployment is the caller's own"
                },
            ),
            Some(action) => reads_as(model, action, state),
        };
        led_by = *action;
        let wrote = state.wrote.map_or_else(
            || "nothing".to_owned(),
            |wrote| {
                format!(
                    "{:?} under a yes that {}",
                    wrote.plan,
                    if wrote.valid {
                        "counts"
                    } else {
                        "doesn't count"
                    }
                )
            },
        );
        let volume = if model.command == Command::Drain {
            format!(
                " server=(global {:?}, Cloud reads {}, Engine lists it {}, services {})",
                state.global,
                state.silent.map_or_else(
                    || "it now".to_owned(),
                    |seen| format!("its last rows {seen:?}")
                ),
                !state.unlisted,
                if state.off { "off" } else { "on" },
            )
        } else {
            String::new()
        };
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    plan={:?} key={} exec={:?} wrote={wrote}{volume}",
            state.live,
            if state.trusted { "accepted" } else { "revoked" },
            state.exec,
        );
    }
    story
}

/// The step `action` took, reaching `after`.
fn reads_as(model: &ApprovalBinding, action: Action, after: &State) -> String {
    let broken = model.broken;
    let outcome = match after.exec {
        Exec::Ran => "and it runs".to_owned(),
        Exec::Refused { why, .. } => format!("and it is refused: {why:?}"),
        Exec::Resending => "and Cloud's first call asks for the yes's digest".to_owned(),
        Exec::Waiting { digest } => format!("and it waits, holding digest {digest:?}"),
        Exec::Covered { digest } => format!("and it matches digest {digest:?}"),
        Exec::Off => "and services go off, the second read to come".to_owned(),
        Exec::Ready => String::new(),
    };
    match action {
        Action::Edit(plan) => format!("editor: {}", edit_words(plan)),
        Action::Global { chosen: true } => {
            "server: a Service the Drain's scope chose is redeployed there as a Global".to_owned()
        }
        Action::Global { chosen: false } => {
            "server: a Full caller starts a user Global there, outside the Drain's scope".to_owned()
        }
        Action::Silent => {
            "server: it stops answering Cloud's probes, so the frame lists it unanswered with its last rows"
                .to_owned()
        }
        Action::Unlisted => "server: it stops answering the Engine's listing".to_owned(),
        Action::Revoke => {
            "remover: set_device removes the Device and its slot under finish_keys, the gate exclusive"
                .to_owned()
        }
        Action::Crash => {
            "Inngest: executeDrainOnce's step dies before the Engine is asked, to run again"
                .to_owned()
        }
        Action::Engine => format!(
            "Engine: drainMachine's preflight lists the drained Server and chosen_on {}, {outcome}",
            engine_words(broken)
        ),
        Action::Reread => format!(
            "Engine: preflight lists the drained Server again with services off, and chosen_on {}, {outcome}",
            engine_words(broken)
        ),
        Action::Send => match model.command {
            Command::Store(_) if after.facts.signer == Signer::Agent && !broken.agent_yes_unrefused => {
                format!("executor: decideProposal refuses the agent, approvals:answer being PERSON_ONLY, {outcome}")
            }
            Command::Store(write) if after.facts.signer == Signer::Cloud => format!(
                "executor: writeDecided's first Store call carries no yes, {} weighs `required`, {outcome}",
                gate_words(write)
            ),
            Command::Store(write) if broken.cloud_calls_twice => format!(
                "executor: handleConfigRequest's first Store call carries no yes (under Broken), {} weighs `required`, {outcome}",
                gate_words(write)
            ),
            Command::Store(write) => format!(
                "executor: the Proposal's step (runCall, writeCall) sends the yes into the write, {} weighs it there{}, {outcome}",
                gate_words(write),
                if broken == Broken::default() {
                    ""
                } else {
                    " (under Broken)"
                }
            ),
            Command::Drain => format!(
                "executor: the Proposal's step calls drainServer, which plans, drainRefusal{} and gateOperation weighs the yes, {outcome}",
                cloud_words(broken)
            ),
            Command::Machine(Route::Turned) => {
                format!("executor: the call arrives and waits for its turn, {outcome}")
            }
            Command::Machine(Route::Installed) => format!(
                "executor: finish_installed's admit_installation checks the caller's access and the work drains, {outcome}"
            ),
            Command::Machine(Route::Forget) if broken.forget_unsigned => format!(
                "executor: forget takes the call with no approval asked (under Broken), {outcome}"
            ),
            Command::Machine(Route::Forget) => format!(
                "executor: forget's admit_removal checks the approval against the trusted keys and waits for finish_members, {outcome}"
            ),
        },
        Action::Resend => match model.command {
            Command::Store(write) if after.facts.signer == Signer::Cloud => format!(
                "executor: writeDecided's second Store call carries Cloud's yes to the digest the Store named, {} weighs it, {outcome}",
                gate_words(write)
            ),
            Command::Store(write) => format!(
                "executor: handleConfigRequest's second Store call carries the yes (under Broken), {} weighs it, {outcome}",
                gate_words(write)
            ),
            Command::Drain | Command::Machine(_) => outcome,
        },
        Action::Run => match model.command {
            Command::Drain => format!(
                "Inngest: executeDrainOnce plans again, drainRefusal{} and stillCovered compares the row, {outcome}",
                cloud_words(broken)
            ),
            Command::Machine(Route::Turned) if broken.turn_trusts_arrival => format!(
                "Machine: finish_admitted takes its claims and runs what arrival admitted, unchecked (under Broken), {outcome}"
            ),
            Command::Machine(Route::Turned) => format!(
                "Machine: finish_admitted takes its claims, then admit_installation checks the caller's access under them, {outcome}"
            ),
            Command::Machine(Route::Forget)
                if broken.forget_trusts_arrival || broken.forget_unsigned =>
            {
                format!(
                    "Machine: finish_members takes its claims and forgets the Server, the approval unchecked (under Broken), {outcome}"
                )
            }
            Command::Machine(Route::Forget) => format!(
                "Machine: finish_members takes its claims, then admit_removal checks the approval against the keys trusted now, {outcome}"
            ),
            Command::Machine(Route::Installed) if broken.installed_trusts_arrival => format!(
                "Machine: the work takes service_turn and removes the Container, unchecked (under Broken), {outcome}"
            ),
            Command::Machine(Route::Installed) => format!(
                "Machine: the work takes service_turn, which checks the caller's access under it, {outcome}"
            ),
            Command::Store(_) => outcome,
        },
    }
}

const fn edit_words(plan: Plan) -> &'static str {
    match plan {
        Plan::Asked => "the plan goes back to the one asked about",
        Plan::Other => {
            "the plan moves on: it now destroys something else at a new version, or the Drain's preview moves or leaves other Services"
        }
        Plan::Harmless => "the plan changes to one that destroys nothing",
        Plan::Discarded => "the draft is discarded: nothing is staged, Working State is Head",
        Plan::Forgets => {
            "every Server leaves: forgettable answers Forgotten, so the Store only forgets what ran"
        }
        Plan::Gone => "the drained Server leaves the frame: drainPlan answers null",
        Plan::Started => {
            "the runner claims the queued Deployment: it is running now, at the same review version"
        }
        Plan::Global => "a user Global runs on the drained Server",
    }
}

/// What `chosen_on` refuses, as `broken` leaves it.
const fn engine_words(broken: Broken) -> &'static str {
    match (
        broken.engine_skips_globals,
        broken.engine_global_scoped,
        broken.engine_reads_unlisted_empty,
    ) {
        (true, _, _) => "drains past any Global (under Broken)",
        (false, true, _) => "looks for a Global only among the chosen Services (under Broken)",
        (false, false, true) => {
            "reads a Server that didn't answer as running nothing (under Broken)"
        }
        (false, false, false) => "refuses a Server it can't list or that runs a user Global",
    }
}

/// What `drainRefusal` reads, as `broken` leaves it.
const fn cloud_words(broken: Broken) -> &'static str {
    if broken.cloud_reads_unanswered {
        " reads an unanswered Server's last rows (under Broken)"
    } else {
        " refuses an unanswered Server or a user Global"
    }
}

const fn gate_words(write: Write) -> &'static str {
    match write {
        Write::Save => "publish and review::approve",
        Write::Deploy => "review::approve (Shipping::Deploy)",
        Write::Retry => "approve_retry",
        Write::RemovalRetry => "admit's removal arm, ask_taking_off and approve_shut_down",
        Write::ShutDown => "shut_down, ask_taking_off and approve_shut_down",
        Write::Remove => "removal::gate",
        Write::Cancel => "removal::cancel and approve_cancel",
        Write::Move => "move_asks and approve_move",
        Write::Latest => "admit's latest and approve_latest",
    }
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{Narrated, Path, breaks_where, check, first_break, last};

    impl Narrated for ApprovalBinding {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(self, path)
        }
    }

    fn code(command: Command) -> ApprovalBinding {
        without(command, Broken::default())
    }

    const fn without(command: Command, broken: Broken) -> ApprovalBinding {
        ApprovalBinding {
            command,
            broken,
            open_paths: false,
        }
    }

    /// The code with the changes its digest doesn't bind.
    fn open(command: Command) -> ApprovalBinding {
        ApprovalBinding {
            open_paths: true,
            ..code(command)
        }
    }

    /// The first path in BFS order that breaks the property under `model` and ends in a
    /// state `ends` accepts, printed as a story.
    fn breaks_ending(
        model: ApprovalBinding,
        ends: impl Fn(&State) -> bool + Send + Sync + 'static,
    ) -> Path<ApprovalBinding> {
        breaks_where(model, BOUND, move |path| ends(&last(path)))
    }

    /// The first break that runs `plan` under a yes that counts: a person's, or Cloud's own.
    fn yes_runs(model: ApprovalBinding, plan: Plan) -> State {
        last(&breaks_ending(model, move |state| {
            state.wrote
                == Some(Wrote {
                    plan,
                    valid: true,
                    yes: true,
                })
        }))
    }

    #[test]
    fn the_code_binds_every_yes_to_its_plan_and_moment() {
        for command in Command::ALL {
            let checker = check(code(command));
            println!("{command:?}: {} states", checker.unique_state_count());
            checker.assert_properties();
        }
    }

    /// f06d2a6351, Cloud's half. Cloud called the Store with no yes and resent the yes only
    /// after an ask that named its digest. A plan edited to destroy nothing never asked, so
    /// the first call wrote it, and the yes the request carried was never weighed.
    #[test]
    fn a_save_needs_its_yes_in_the_write() {
        for write in [Write::Save, Write::Deploy] {
            let broken = Broken {
                cloud_calls_twice: true,
                ..Broken::default()
            };
            let ran = yes_runs(without(Command::Store(write), broken), Plan::Harmless);
            assert_eq!(ran.exec, Exec::Ran, "{write:?}");
        }
    }

    /// f06d2a6351, the Store's half: with the yes in the write, `approve`'s shortcut for a
    /// plan that destroys nothing still let it through unweighed.
    #[test]
    fn approve_weighs_a_carried_yes_before_its_shortcut() {
        for write in [Write::Save, Write::Deploy] {
            let broken = Broken {
                approve_skips_yes: true,
                ..Broken::default()
            };
            yes_runs(without(Command::Store(write), broken), Plan::Harmless);
        }
    }

    /// 0f29e0d3f3: a Save with nothing staged returned before any gate, so a yes to a draft
    /// someone discarded answered success.
    #[test]
    fn an_empty_save_weighs_its_yes() {
        let broken = Broken {
            empty_save_skips_yes: true,
            ..Broken::default()
        };
        yes_runs(
            without(Command::Store(Write::Save), broken),
            Plan::Discarded,
        );
    }

    /// 0f29e0d3f3: once 8836d08f2f weighed a carried yes when every Server left, the digest
    /// still bound no `forgets`, so a yes to taking Services off forgot them.
    #[test]
    fn a_shutdown_binds_whether_it_only_forgets() {
        for write in [Write::ShutDown, Write::RemovalRetry] {
            let broken = Broken {
                forget_unbound: true,
                ..Broken::default()
            };
            yes_runs(without(Command::Store(write), broken), Plan::Forgets);
        }
    }

    /// 0f29e0d3f3: a cancel weighed nothing unless it stopped someone else's Deployment, so
    /// a yes to cancelling one's own ran after the Environment moved on.
    #[test]
    fn a_cancel_weighs_its_yes_whoever_admitted_the_deployment() {
        let broken = Broken {
            cancel_skips_unless_theirs: true,
            ..Broken::default()
        };
        let ran = yes_runs(without(Command::Store(Write::Cancel), broken), Plan::Other);
        assert!(!ran.facts.theirs, "the caller's own Deployment");
    }

    /// 8836d08f2f: each shortcut that let a write through unasked ran before the digest
    /// comparison. Each flag restores one, and each breaks the property alone.
    #[test]
    fn every_shortcut_weighs_a_carried_yes() {
        let cases: [(Write, Broken, Plan); 6] = [
            (
                Write::Retry,
                Broken {
                    retry_skips_yes: true,
                    ..Broken::default()
                },
                Plan::Harmless,
            ),
            (
                Write::ShutDown,
                Broken {
                    shutdown_skips_yes: true,
                    ..Broken::default()
                },
                Plan::Harmless,
            ),
            (
                Write::ShutDown,
                Broken {
                    forget_skips_yes: true,
                    ..Broken::default()
                },
                Plan::Forgets,
            ),
            (
                Write::RemovalRetry,
                Broken {
                    forget_skips_yes: true,
                    ..Broken::default()
                },
                Plan::Forgets,
            ),
            (
                Write::Remove,
                Broken {
                    remove_skips_yes: true,
                    ..Broken::default()
                },
                Plan::Harmless,
            ),
            (
                Write::Move,
                Broken {
                    move_skips_yes: true,
                    ..Broken::default()
                },
                Plan::Other,
            ),
        ];
        for (write, broken, plan) in cases {
            yes_runs(without(Command::Store(write), broken), plan);
        }
    }

    /// 8836d08f2f: `approve_cancel` returned outside a Protected Environment, so a yes to
    /// cancelling someone else's Deployment ran after the Environment moved on.
    #[test]
    fn a_cancel_weighs_its_yes() {
        let broken = Broken {
            cancel_skips_yes: true,
            ..Broken::default()
        };
        breaks_ending(without(Command::Store(Write::Cancel), broken), |state| {
            state.facts.signer == Signer::Person
                && state.facts.theirs
                && state.wrote
                    == Some(Wrote {
                        plan: Plan::Other,
                        valid: true,
                        yes: true,
                    })
        });
    }

    /// 1c93248b9b: the Config API took an agent's yes. With the yes in the write, the Store
    /// runs an agent's echo of the digest an ask showed it. Today the Config API reads no
    /// yes, and `decideProposal` refuses an agent's answer (`PERSON_ONLY`).
    #[test]
    fn the_config_api_refuses_an_agent_s_yes() {
        let broken = Broken {
            agent_yes_unrefused: true,
            ..Broken::default()
        };
        breaks_ending(without(Command::Store(Write::Save), broken), |state| {
            state.facts.signer == Signer::Agent
                && state.wrote
                    == Some(Wrote {
                        plan: Plan::Asked,
                        valid: false,
                        yes: true,
                    })
        });
    }

    /// 1c93248b9b as the handler stood then: two calls and no agent check, so an agent's
    /// resend of the asked digest went through on the second call.
    #[test]
    fn the_two_call_handler_ran_an_agent_s_yes() {
        let broken = Broken {
            cloud_calls_twice: true,
            agent_yes_unrefused: true,
            ..Broken::default()
        };
        let path = breaks_ending(without(Command::Store(Write::Save), broken), |state| {
            state.facts.signer == Signer::Agent
                && state.wrote.is_some_and(|wrote| wrote.plan == Plan::Asked)
        });
        assert!(
            path.iter()
                .any(|(_, action)| *action == Some(Action::Resend))
        );
    }

    /// 1c93248b9b: `gateOperation` let a Drain with no effects through before comparing a
    /// carried digest, and recorded that plan's digest, so the fixed `stillCovered` then
    /// matched it. `drainPlan` names no effects, so every Drain whose preview moved since
    /// the yes ran.
    #[test]
    fn a_drain_s_gate_weighs_its_yes_before_its_shortcut() {
        let broken = Broken {
            gate_skips_yes: true,
            ..Broken::default()
        };
        yes_runs(without(Command::Drain, broken), Plan::Other);
    }

    /// 1c93248b9b: `stillCovered` covered any plan with no effects, so a Drain a person
    /// said yes to ran once its preview moved after its gate.
    #[test]
    fn a_drain_runs_only_its_exact_plan() {
        let broken = Broken {
            drain_runs_harmless: true,
            ..Broken::default()
        };
        yes_runs(without(Command::Drain, broken), Plan::Other);
    }

    /// bad55e1aed: `stillCovered` still covered a Drain whose Server left the frame.
    #[test]
    fn a_drain_runs_only_on_a_present_plan() {
        let broken = Broken {
            drain_runs_gone: true,
            ..Broken::default()
        };
        yes_runs(without(Command::Drain, broken), Plan::Gone);
    }

    /// 273b77fabc: a Server checked an Operator's teardown when the request arrived and ran
    /// it whenever its turn came. Its statements are gone (cfd221baf1), so this replays the
    /// shape on what authorizes the call now, the caller's management access, on the route
    /// that checks it under the turn.
    #[test]
    fn a_turn_checks_the_caller_again() {
        let broken = Broken {
            turn_trusts_arrival: true,
            ..Broken::default()
        };
        let ran = last(&breaks_ending(
            without(Command::Machine(Route::Turned), broken),
            |state| state.wrote.is_some(),
        ));
        assert!(!ran.trusted, "the key was revoked before the turn");
    }

    /// #4558: `finish_installed` checked the caller's management access when the call
    /// arrived; its work drained, then took `exclusive_turn`, which checked nothing, and
    /// removed the Container. A Device removed while it drained still had its Container
    /// removed.
    #[test]
    fn an_installed_step_checks_the_caller_again_under_its_turn() {
        let broken = Broken {
            installed_trusts_arrival: true,
            ..Broken::default()
        };
        let ran = last(&breaks_ending(
            without(Command::Machine(Route::Installed), broken),
            |state| state.wrote.is_some(),
        ));
        assert!(!ran.trusted, "the key was revoked while the call drained");
    }

    #[test]
    fn a_forget_from_cloud_needs_a_key_the_machine_trusts() {
        let broken = Broken {
            forget_unsigned: true,
            ..Broken::default()
        };
        let ran = last(&breaks_ending(
            without(Command::Machine(Route::Forget), broken),
            |state| state.wrote.is_some(),
        ));
        assert!(!ran.trusted, "no trusted key approved the Forget that ran");
    }

    #[test]
    fn a_forget_checks_its_approval_again_under_its_claims() {
        let broken = Broken {
            forget_trusts_arrival: true,
            ..Broken::default()
        };
        let ran = last(&breaks_ending(
            without(Command::Machine(Route::Forget), broken),
            |state| state.wrote.is_some(),
        ));
        assert!(!ran.trusted, "the signer's key was removed before the turn");
    }

    /// Open, #4555. A Cancel's digest binds the Deployment and the review version. The
    /// runner's claim moves neither, so a yes given to take a queued Deployment out of the
    /// queue stops it partway once it runs, the caller's own or someone else's.
    #[test]
    fn a_cancel_s_yes_while_queued_stops_a_started_deployment() {
        for theirs in [true, false] {
            breaks_ending(open(Command::Store(Write::Cancel)), move |state| {
                state.facts.theirs == theirs
                    && state.wrote
                        == Some(Wrote {
                            plan: Plan::Started,
                            valid: true,
                            yes: true,
                        })
            });
        }
    }

    /// The Drain under `broken` reaches an effect a user Global sat beside, on a path
    /// `ends` accepts.
    fn drains_beside_a_global(
        broken: Broken,
        ends: impl Fn(&State) -> bool + Send + Sync + 'static,
    ) -> State {
        last(&breaks_ending(
            without(Command::Drain, broken),
            move |state| {
                state.wrote
                    == Some(Wrote {
                        plan: Plan::Global,
                        valid: true,
                        yes: true,
                    })
                    && ends(state)
            },
        ))
    }

    /// #4567, the fix itself. As `main` did before it, the Engine drains a Server running a
    /// user Global, so one that landed after Cloud's compare loses the copy there, which
    /// may be its last that works while the others crash-loop.
    #[test]
    fn the_engine_refuses_a_drain_beside_a_user_global() {
        let broken = Broken {
            engine_skips_globals: true,
            ..Broken::default()
        };
        drains_beside_a_global(broken, |state| {
            state.global.is_some_and(|global| {
                global.chosen && matches!(global.before, Before::Read | Before::Reread)
            })
        });
    }

    /// #4567 before its fourth round: `chosen_on` looked for a Global only in the scope Cloud
    /// saved at the request, so a Global that landed after Cloud's compare, never in that
    /// scope, was drained beside. A Global the scope chose was still refused.
    #[test]
    fn the_engine_refuses_a_global_its_scope_left_out() {
        let broken = Broken {
            engine_global_scoped: true,
            ..Broken::default()
        };
        let model = without(Command::Drain, broken);
        drains_beside_a_global(broken, |state| {
            state.global.is_some_and(|global| !global.chosen)
        });
        let chosen = first_break(
            model,
            BOUND,
            |path| last(path).global.is_some_and(|global| global.chosen),
            false,
        );
        assert!(
            chosen.is_none(),
            "a Global the scope chose is still refused"
        );
    }

    /// A guard, not a past bug: `chosen_on` refuses a Server whose listing didn't answer.
    /// Read as running nothing, a Server that runs a Global unseen is drained.
    #[test]
    fn the_engine_refuses_a_server_it_cannot_list() {
        let broken = Broken {
            engine_reads_unlisted_empty: true,
            ..Broken::default()
        };
        drains_beside_a_global(broken, |state| state.unlisted);
    }

    /// #4567 before its fourth round: `drainPlan` read a Server the frame lists
    /// `unanswered` from the rows it last reported, so `stillCovered` matched the yes's
    /// digest while the plan the Engine then ran had moved on.
    #[test]
    fn cloud_refuses_a_server_that_stopped_answering() {
        let broken = Broken {
            cloud_reads_unanswered: true,
            ..Broken::default()
        };
        let ran = last(&breaks_ending(without(Command::Drain, broken), |state| {
            state.silent.is_some()
                && state
                    .wrote
                    .is_some_and(|wrote| wrote.plan != Plan::Asked && wrote.valid)
        }));
        assert_eq!(
            ran.silent.map(|seen| seen.plan),
            Some(Plan::Asked),
            "its last rows matched the yes"
        );
    }
}
