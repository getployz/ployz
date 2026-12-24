//! - Cloud's `Grant`: `admit_rule_grant` restates `LocalMachine::admit_rule_grant`
//!   (rule_grant.rs), with the pick's floor and the spend in
//!   `ConsumptionLog::consume_rule_proof`, and the cache in `AutoDeployRule::build_policy`
//!   and `cache_scope` (ployz's handlers/build/rule.rs).
//! - Cloud's `ServerBuild`: `admit_server_build` restates `LocalMachine::check_rule_build`
//!   (rule_deploy.rs), called from build/source.rs and `still_approved` in ployzd-core's
//!   build.rs, then the branch-head check in build/source.rs, and `SealingKey::rule_built`
//!   (sealing_key.rs).
//! - Cloud's `Create`: `admit_rule_deploy` restates its namesake and
//!   `rule_deploy_admitted` (rule_deploy.rs) with `AutoDeployRule::verify_creation`,
//!   `rule_floor`, `issued_floor`, and `holds` and `issue` over `VerifiedBuild::input`.
//!   `newest_commit` is left out, so any build of a head runs; `newest` models it alone.
//! - Cloud's `KeptStart`: `admit_kept` restates `Standing::admits` on `AdmittedBy::Rule`
//!   and its `selected: KeptSelected` (admission.rs). The copy ran, so its rule's mark
//!   isn't read; `verify-rule-end` holds a copy that never ran to it.
//! - Cloud's `Repeat`: `admit_repeat` restates `LocalMachine::repeated` and `find_rule_copy`
//!   (rule_copy.rs), then `Standing::admits`.
//! - `verify_selected` restates `AutoDeployRule::verify_selected` (rule.rs), its signer
//!   trusted for `Ask::Selected` (trusted_key.rs, scope.rs).
//! - `mark_rule` restates `ConsumptionLog::mark_rule` and `check_mark` (consumption.rs).

use std::{collections::BTreeSet, fmt::Write as _};

use ployz_decide::rule_mark::Mark;
use stateright::{Model, Property};

mod newest;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Commit {
    P,
    H,
    X,
}

impl Commit {
    const ALL: [Self; 3] = [Self::P, Self::H, Self::X];
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Service {
    Web,
    Worker,
    Cron,
    Api,
}

impl Service {
    const PRODUCERS: [Self; 2] = [Self::Web, Self::Api];
    const RUNNERS: [Self; 3] = [Self::Web, Self::Worker, Self::Cron];
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Body {
    A,
    B,
    Next,
    Ended,
}

impl Body {
    const fn generation(self) -> u8 {
        match self {
            Self::A | Self::B => 1,
            Self::Next | Self::Ended => 2,
        }
    }

    const fn ended(self) -> bool {
        matches!(self, Self::Ended)
    }

    const fn mark(self) -> Mark {
        Mark {
            generation: self.generation() as u64,
            ended: self.ended(),
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Sel {
    S1,
    S2,
}

impl Sel {
    const fn body(self) -> Body {
        match self {
            Self::S1 => Body::A,
            Self::S2 => Body::Next,
        }
    }

    const fn generation(self) -> u8 {
        self.body().generation()
    }

    const fn commit(self) -> Commit {
        Commit::P
    }

    const fn builder(self) -> Service {
        Service::Web
    }

    const fn runs(self, service: Service) -> bool {
        matches!(service, Service::Web | Service::Worker)
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Authority {
    Head,
    Selected(Sel),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
struct Receipt {
    rule: Body,
    commit: Commit,
    authority: Authority,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Evidence {
    Online {
        commit: Commit,
        authority: Authority,
    },
    Verified(Receipt),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum M {
    One,
    Two,
}

impl M {
    const ALL: [Self; 2] = [Self::One, Self::Two];
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Kept {
    version: Version,
    rotation: Rotation,
    running: bool,
}

/// What a copy runs: a Service, with the settings of one rule body and the commit of one
/// pick, which `PayloadDigest` tells apart.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Version {
    service: Service,
    rule: Body,
    selected: Sel,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Rotation {
    Pending,
    In,
    Held,
    Out,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Machine {
    mark: Option<Mark>,
    knows_removal: bool,
    knows_forget: bool,
    kept: Option<Kept>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Forgot {
    service: Service,
    next: bool,
    s2: bool,
}

#[derive(Clone, Copy, Debug)]
enum Statement {
    Rule(Body),
    Selected(Sel),
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Broke {
    secrets: bool,
    run: bool,
    generation: bool,
    cache: bool,
    trust: bool,
    checkout: bool,
    ended: bool,
    kept: bool,
    repeat: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Took {
    SelectedGrant,
    SelectedRun,
    Replay,
    Repick,
    KeptRestart,
    KeptRefused,
    KeptPastRule,
    Repeated,
    EndBeatsLive,
    ServerBuilt,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    pushed: bool,
    next_signed: bool,
    end_signed: bool,
    repicked: bool,
    removed: bool,
    forgot: Option<Forgot>,
    one: Machine,
    two: Machine,
    receipts: BTreeSet<Receipt>,
    broke: Broke,
    took: Option<Took>,
}

impl State {
    const fn head(&self) -> Commit {
        if self.pushed { Commit::H } else { Commit::P }
    }

    const fn machine(&self, m: M) -> &Machine {
        match m {
            M::One => &self.one,
            M::Two => &self.two,
        }
    }

    const fn machine_mut(&mut self, m: M) -> &mut Machine {
        match m {
            M::One => &mut self.one,
            M::Two => &mut self.two,
        }
    }

    fn signed(&self) -> impl Iterator<Item = Sel> {
        [Sel::S1]
            .into_iter()
            .chain(self.repicked.then_some(Sel::S2))
    }

    const fn trusts(&self, m: M) -> bool {
        !(self.removed && self.machine(m).knows_removal)
    }

    fn retired(&self, m: M, statement: Statement, service: Service) -> bool {
        let Some(forgot) = self.forgot else {
            return false;
        };
        self.machine(m).knows_forget
            && forgot.service == service
            && match statement {
                Statement::Rule(Body::A | Body::B) | Statement::Selected(Sel::S1) => true,
                Statement::Rule(Body::Next | Body::Ended) => forgot.next,
                Statement::Selected(Sel::S2) => forgot.s2,
            }
    }

    fn ended_on(&self, m: M) -> bool {
        self.end_signed && self.machine(m).mark == Some(Body::Ended.mark())
    }

    fn mark_generation(&self, m: M) -> u8 {
        self.machine(m).mark.map_or(0, |mark| {
            u8::try_from(mark.generation).expect("a model generation")
        })
    }

    fn serves(&self, version: Version) -> bool {
        M::ALL.into_iter().any(|m| {
            self.machine(m).kept.is_some_and(|kept| {
                kept.version == version && kept.rotation == Rotation::In && kept.running
            })
        })
    }

    fn stands(&self, m: M, sel: Sel, service: Service) -> bool {
        self.trusts(m) && !self.retired(m, Statement::Selected(sel), service)
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Grant {
    machine: M,
    rule: Body,
    service: Service,
    authority: Authority,
    input: Commit,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Create {
    machine: M,
    service: Service,
    rule: Body,
    evidence: Evidence,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Fact {
    Removal,
    Forget,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Push,
    Approve(Body),
    Repick,
    Remove,
    Forget(Service),
    Learn(M, Fact),
    Crash(M),
    Grant(Grant),
    /// Cloud's Build Order reaches a Machine's own builder (build/source.rs).
    ServerBuild(Grant),
    Create(Create),
    KeptStart(M),
    /// Cloud asks a Machine for another copy of a version, with nothing signed.
    Repeat(M, Version),
    GoIn(M),
    Hold(M),
    GoOut(M),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Why {
    Superseded,
    Ended,
    Floor,
    Untrusted,
    Generation,
    RuleBody,
    Commit,
    Service,
    Mac,
    NothingKept,
    NotServed,
}

/// How a copy came to start: on a build checked online, on a Machine's own answer for one,
/// or as a version that ran already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    Online,
    Verified,
    Again,
}

#[derive(Clone, Copy, Debug)]
enum Role {
    Producer,
    Runner,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag removes one independent guard"
)]
struct Broken {
    no_service_check: bool,
    no_consumer_check: bool,
    create_only: bool,
    no_body_hash: bool,
    mac_crosses_generations: bool,
    sha_as_commit: bool,
    cache_on: bool,
    kept_start_skips_selected: bool,
    kept_start_reads_mark: bool,
    repeats_any_rotation: bool,
    repeats_held: bool,
    repeats_stopped: bool,
    repeats_any_version: bool,
    ended_unchecked: bool,
    server_build_takes_pick: bool,
}

#[derive(Clone, Copy, Debug)]
struct SelectedCommit {
    broken: Broken,
    run: Run,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Run {
    Main,
    ServerBuilds,
    BothEnds,
    Repeats,
}

impl SelectedCommit {
    fn verify_selected(
        &self,
        state: &State,
        m: M,
        (rule, sel): (Body, Sel),
        role: Role,
        commit: Commit,
        service: Service,
    ) -> Result<(), Why> {
        if !state.trusts(m) {
            return Err(Why::Untrusted);
        }
        if sel.generation() != rule.generation() {
            return Err(Why::Generation);
        }
        if !self.broken.no_body_hash && sel.body() != rule {
            return Err(Why::RuleBody);
        }
        if sel.commit() != commit {
            return Err(Why::Commit);
        }
        let named = match role {
            Role::Producer => self.broken.no_service_check || sel.builder() == service,
            Role::Runner => self.broken.no_consumer_check || sel.runs(service),
        };
        if !named {
            return Err(Why::Service);
        }
        if state.retired(m, Statement::Selected(sel), service) {
            return Err(Why::Floor);
        }
        Ok(())
    }

    fn mark_rule(state: &mut State, m: M, rule: Body) -> Result<(), Why> {
        let proposed = rule.mark();
        let mark = state.machine(m).mark;
        if let Some(kept) = mark
            && kept.supersedes(proposed)
        {
            if kept.generation == proposed.generation {
                state.took = Some(Took::EndBeatsLive);
            }
            return Err(Why::Superseded);
        }
        if mark.is_none_or(|kept| kept.rises_to(proposed)) {
            state.machine_mut(m).mark = Some(proposed);
        }
        Ok(())
    }

    /// `check_rule_build`: the mark, the end, `verify_authority`, which refuses a pick, and
    /// the floor; then build/source.rs's check that the branch head is the pinned commit.
    fn admit_server_build(&self, state: &mut State, ask: Grant) -> Result<(), Why> {
        let Grant {
            machine: m,
            rule,
            service,
            authority,
            input,
        } = ask;
        Self::mark_rule(state, m, rule)?;
        if rule.ended() {
            return Err(Why::Ended);
        }
        match authority {
            Authority::Selected(_) if !self.broken.server_build_takes_pick => {
                return Err(Why::Commit);
            }
            Authority::Selected(_) => {}
            Authority::Head => {
                if input != state.head() {
                    return Err(Why::Commit);
                }
            }
        }
        if state.retired(m, Statement::Rule(rule), service) {
            return Err(Why::Floor);
        }
        Ok(())
    }

    fn admit_rule_grant(&self, state: &mut State, ask: Grant) -> Result<bool, Why> {
        let Grant {
            machine: m,
            rule,
            service,
            authority,
            input,
        } = ask;
        Self::mark_rule(state, m, rule)?;
        if rule.ended() && !self.broken.ended_unchecked {
            return Err(Why::Ended);
        }
        if state.retired(m, Statement::Rule(rule), service) {
            return Err(Why::Floor);
        }
        // GitHub's `sha` is the branch head the dispatch ran on; the audience binds the
        // commit the pinned builder checked out, `input`, which Cloud names as
        // `grant.commit`.
        let sha = state.head();
        match authority {
            Authority::Head => {
                if input != sha || state.head() != input {
                    return Err(Why::Commit);
                }
            }
            Authority::Selected(sel) => {
                if !self.broken.create_only {
                    let commit = if self.broken.sha_as_commit {
                        sha
                    } else {
                        input
                    };
                    self.verify_selected(state, m, (rule, sel), Role::Producer, commit, service)?;
                }
            }
        }
        Ok(match authority {
            Authority::Head => true,
            Authority::Selected(_) => self.broken.cache_on,
        })
    }

    fn admit_rule_deploy(&self, state: &mut State, ask: Create) -> Result<(Receipt, u8), Why> {
        let Create {
            machine: m,
            service,
            rule,
            evidence,
        } = ask;
        Self::mark_rule(state, m, rule)?;
        if state.retired(m, Statement::Rule(rule), service) {
            return Err(Why::Floor);
        }
        let (commit, authority, generation) = match evidence {
            Evidence::Online { commit, authority } => {
                if authority == Authority::Head && commit != state.head() {
                    return Err(Why::Commit);
                }
                (commit, authority, rule.generation())
            }
            Evidence::Verified(receipt) => {
                (receipt.commit, receipt.authority, receipt.rule.generation())
            }
        };
        if let Authority::Selected(sel) = authority {
            let checked = match evidence {
                Evidence::Online { .. } if self.broken.sha_as_commit => state.head(),
                Evidence::Online { .. } | Evidence::Verified(_) => commit,
            };
            self.verify_selected(state, m, (rule, sel), Role::Runner, checked, service)?;
        }
        if rule.ended() {
            return Err(Why::Ended);
        }
        if !self.broken.mac_crosses_generations && generation != rule.generation() {
            return Err(Why::Generation);
        }
        if let Evidence::Verified(receipt) = evidence
            && !self.broken.mac_crosses_generations
            && receipt.rule != rule
        {
            return Err(Why::Mac);
        }
        Ok((
            Receipt {
                rule,
                commit,
                authority,
            },
            generation,
        ))
    }

    fn admit_kept(&self, state: &State, m: M) -> Result<Version, Why> {
        let Some(kept) = state.machine(m).kept.filter(|kept| !kept.running) else {
            return Err(Why::NothingKept);
        };
        self.stands(state, m, kept.version)?;
        if self.broken.kept_start_reads_mark
            && !state
                .machine(m)
                .mark
                .is_some_and(|mark| mark.admits(kept.version.rule.generation().into()))
        {
            return Err(Why::Generation);
        }
        Ok(kept.version)
    }

    fn admit_repeat(&self, state: &State, m: M, version: Version) -> Result<Version, Why> {
        let served = M::ALL.into_iter().any(|m| {
            state.machine(m).kept.is_some_and(|kept| {
                kept.version.service == version.service
                    && (self.broken.repeats_any_version || kept.version == version)
                    && (self.broken.repeats_any_rotation
                        || kept.rotation == Rotation::In
                        || (self.broken.repeats_held && kept.rotation == Rotation::Held))
                    && (self.broken.repeats_stopped || kept.running)
            })
        });
        if !served {
            return Err(Why::NotServed);
        }
        self.stands(state, m, version)?;
        Ok(version)
    }

    /// `Standing::admits` on `AdmittedBy::Rule`.
    fn stands(&self, state: &State, m: M, version: Version) -> Result<(), Why> {
        let Version {
            service,
            rule,
            selected,
        } = version;
        let checks_selected = !self.broken.kept_start_skips_selected;
        if checks_selected && !state.trusts(m) {
            return Err(Why::Untrusted);
        }
        if state.retired(m, Statement::Rule(rule), service)
            || (checks_selected && state.retired(m, Statement::Selected(selected), service))
        {
            return Err(Why::Floor);
        }
        Ok(())
    }

    fn granted(state: &mut State, ask: Grant, cache: bool) {
        let m = ask.machine;
        let head = state.head();
        let mark = state.mark_generation(m);
        let signed_for = |sel: Sel| {
            sel.builder() == ask.service
                && sel.commit() == ask.input
                && state.stands(m, sel, ask.service)
                && sel.generation() == mark
                && sel.body() == ask.rule
        };
        let secrets = ask.input == head || state.signed().any(signed_for);
        let checkout = ask.input == head || state.signed().any(|sel| sel.commit() == ask.input);
        let trust = match ask.authority {
            Authority::Head => true,
            Authority::Selected(sel) => state.stands(m, sel, ask.service),
        };
        let generation = ask.rule.generation() == mark;
        let ended = !state.ended_on(m);
        let broke = &mut state.broke;
        broke.secrets |= !secrets;
        broke.checkout |= !checkout;
        broke.cache |= cache && ask.input != head;
        broke.trust |= !trust;
        broke.generation |= !generation;
        broke.ended |= !ended;
        if ask.authority == Authority::Selected(Sel::S1)
            && ask.service == Service::Web
            && ask.input == Commit::P
        {
            state.took = Some(Took::SelectedGrant);
        }
    }

    fn started(
        state: &mut State,
        (m, service): (M, Service),
        (claim, built): (Receipt, u8),
        start: Start,
    ) {
        let head = state.head();
        let named = state
            .signed()
            .any(|sel| sel.runs(service) && sel.commit() == claim.commit);
        let head_build = start != Start::Online && claim.authority == Authority::Head;
        let run = claim.commit == head || head_build || named;
        let mark = state.mark_generation(m);
        let again = start == Start::Again;
        let generation = again || (built == mark && claim.rule.generation() == mark);
        let trust = match claim.authority {
            Authority::Head => true,
            Authority::Selected(sel) => state.stands(m, sel, service),
        };
        let ended = again || !state.ended_on(m);
        let broke = &mut state.broke;
        broke.run |= !run;
        broke.generation |= !generation;
        broke.trust |= !trust;
        broke.ended |= !ended;
    }

    fn again(state: &mut State, m: M, version: Version) {
        let claim = Receipt {
            rule: version.rule,
            commit: version.selected.commit(),
            authority: Authority::Selected(version.selected),
        };
        Self::started(
            state,
            (m, version.service),
            (claim, version.rule.generation()),
            Start::Again,
        );
    }

    fn steps(state: &State, run: Run) -> Vec<Action> {
        let server_builds = run == Run::ServerBuilds;
        let repeats = run == Run::Repeats;
        let mut actions = Vec::new();
        if !state.pushed && !repeats {
            actions.push(Action::Push);
        }
        let both = run == Run::BothEnds;
        if !state.next_signed && (both || !state.end_signed) {
            actions.push(Action::Approve(Body::Next));
        }
        if !state.end_signed && (both || !state.next_signed) {
            actions.push(Action::Approve(Body::Ended));
        }
        if state.next_signed && !state.repicked {
            actions.push(Action::Repick);
        }
        if !state.removed {
            actions.push(Action::Remove);
        }
        if state.forgot.is_none() {
            actions.push(Action::Forget(Service::Web));
        }
        let rules: Vec<Body> = [Body::A, Body::B]
            .into_iter()
            .chain(state.next_signed.then_some(Body::Next))
            .chain(state.end_signed.then_some(Body::Ended))
            .collect();
        let authorities: Vec<Authority> = [Authority::Head, Authority::Selected(Sel::S1)]
            .into_iter()
            .chain(state.repicked.then_some(Authority::Selected(Sel::S2)))
            .collect();
        for m in M::ALL {
            if both && m == M::Two {
                continue;
            }
            let machine = state.machine(m);
            if state.removed && !machine.knows_removal {
                actions.push(Action::Learn(m, Fact::Removal));
            }
            if state.forgot.is_some() && !machine.knows_forget {
                actions.push(Action::Learn(m, Fact::Forget));
            }
            match machine.kept {
                Some(Kept { running: true, .. }) => actions.push(Action::Crash(m)),
                Some(Kept { running: false, .. }) => actions.push(Action::KeptStart(m)),
                None => {}
            }
            if repeats {
                actions.extend(Self::copy_steps(state, m));
                continue;
            }
            for &rule in &rules {
                for &authority in &authorities {
                    for service in Service::PRODUCERS {
                        for input in Commit::ALL {
                            let ask = Grant {
                                machine: m,
                                rule,
                                service,
                                authority,
                                input,
                            };
                            actions.push(if server_builds {
                                Action::ServerBuild(ask)
                            } else {
                                Action::Grant(ask)
                            });
                        }
                    }
                    if server_builds {
                        continue;
                    }
                    for service in Service::RUNNERS {
                        for commit in Commit::ALL {
                            actions.push(Action::Create(Create {
                                machine: m,
                                service,
                                rule,
                                evidence: Evidence::Online { commit, authority },
                            }));
                        }
                    }
                }
                for service in Service::RUNNERS {
                    for &receipt in &state.receipts {
                        actions.push(Action::Create(Create {
                            machine: m,
                            service,
                            rule,
                            evidence: Evidence::Verified(receipt),
                        }));
                    }
                }
            }
        }
        actions
    }

    /// Creates of the pick under either live body, and what Cloud asks of the copies.
    fn copy_steps(state: &State, m: M) -> Vec<Action> {
        let mut actions = Vec::new();
        if let Some(kept) = state.machine(m).kept {
            let moves: &[Action] = match kept.rotation {
                Rotation::Pending => &[Action::GoIn(m), Action::Hold(m)],
                Rotation::In => &[Action::Hold(m), Action::GoOut(m)],
                Rotation::Held => &[Action::GoIn(m), Action::GoOut(m)],
                Rotation::Out => &[],
            };
            actions.extend(
                moves
                    .iter()
                    .filter(|step| kept.running || !matches!(step, Action::GoIn(_))),
            );
        }
        let signed = [
            (Body::A, Sel::S1, true),
            (Body::Next, Sel::S2, state.repicked),
            (Body::Ended, Sel::S1, state.end_signed),
        ];
        for (rule, selected, _) in signed.into_iter().filter(|(.., signed)| *signed) {
            for service in [Service::Web, Service::Worker] {
                actions.push(Action::Create(Create {
                    machine: m,
                    service,
                    rule,
                    evidence: Evidence::Online {
                        commit: Commit::P,
                        authority: Authority::Selected(selected),
                    },
                }));
                actions.push(Action::Repeat(
                    m,
                    Version {
                        service,
                        rule,
                        selected,
                    },
                ));
            }
        }
        actions
    }
}

impl Model for SelectedCommit {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            pushed: false,
            next_signed: false,
            end_signed: false,
            repicked: false,
            removed: false,
            forgot: None,
            one: Machine::default(),
            two: Machine::default(),
            receipts: BTreeSet::new(),
            broke: Broke::default(),
            took: None,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        actions.extend(Self::steps(state, self.run));
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        state.took = None;
        match action {
            Action::Push => state.pushed = true,
            Action::Approve(Body::Ended) => state.end_signed = true,
            Action::Approve(_) => state.next_signed = true,
            Action::Repick => state.repicked = true,
            Action::Remove => state.removed = true,
            Action::Forget(service) => {
                state.forgot = Some(Forgot {
                    service,
                    next: state.next_signed || state.end_signed,
                    s2: state.repicked,
                });
            }
            Action::Learn(m, Fact::Removal) => state.machine_mut(m).knows_removal = true,
            Action::Learn(m, Fact::Forget) => state.machine_mut(m).knows_forget = true,
            Action::Crash(m) => {
                if let Some(kept) = &mut state.machine_mut(m).kept {
                    kept.running = false;
                }
            }
            Action::Grant(ask) => {
                if let Ok(cache) = self.admit_rule_grant(&mut state, ask) {
                    Self::granted(&mut state, ask, cache);
                }
            }
            Action::ServerBuild(ask) => {
                if self.admit_server_build(&mut state, ask).is_ok() {
                    Self::granted(&mut state, ask, false);
                    state.took = Some(Took::ServerBuilt);
                }
            }
            Action::Create(ask) => {
                if let Ok((claim, built)) = self.admit_rule_deploy(&mut state, ask) {
                    let start = match ask.evidence {
                        Evidence::Online { .. } => Start::Online,
                        Evidence::Verified(_) => Start::Verified,
                    };
                    Self::started(
                        &mut state,
                        (ask.machine, ask.service),
                        (claim, built),
                        start,
                    );
                    if start == Start::Online
                        && claim.commit == Commit::P
                        && self.run != Run::Repeats
                    {
                        state.receipts.insert(claim);
                    }
                    if let Authority::Selected(selected) = claim.authority {
                        state.machine_mut(ask.machine).kept = Some(Kept {
                            version: Version {
                                service: ask.service,
                                rule: claim.rule,
                                selected,
                            },
                            rotation: if self.run == Run::Repeats {
                                Rotation::Pending
                            } else {
                                Rotation::In
                            },
                            running: true,
                        });
                        state.took = Some(match (selected, start) {
                            (Sel::S1, Start::Online) => Took::SelectedRun,
                            (Sel::S1, _) => Took::Replay,
                            (Sel::S2, _) => Took::Repick,
                        });
                    }
                }
            }
            Action::KeptStart(m) => match self.admit_kept(&state, m) {
                Ok(version) => {
                    Self::again(&mut state, m, version);
                    if let Some(kept) = &mut state.machine_mut(m).kept {
                        kept.running = true;
                    }
                    state.took = Some(
                        if state.ended_on(m) || state.mark_generation(m) > version.rule.generation()
                        {
                            Took::KeptPastRule
                        } else {
                            Took::KeptRestart
                        },
                    );
                }
                Err(why) => {
                    if why == Why::Untrusted {
                        state.took = Some(Took::KeptRefused);
                    }
                    let gone = state.machine(m).kept.is_some_and(|kept| {
                        let Version {
                            service,
                            rule,
                            selected,
                        } = kept.version;
                        !state.stands(m, selected, service)
                            || state.retired(m, Statement::Rule(rule), service)
                    });
                    state.broke.kept |= !gone;
                }
            },
            Action::Repeat(m, version) => {
                if self.admit_repeat(&state, m, version).is_ok() {
                    state.broke.repeat |= !state.serves(version);
                    Self::again(&mut state, m, version);
                    if state.ended_on(m) {
                        state.took = Some(Took::Repeated);
                    }
                    state.machine_mut(m).kept = Some(Kept {
                        version,
                        rotation: Rotation::Pending,
                        running: true,
                    });
                }
            }
            Action::GoIn(m) => {
                if let Some(kept) = &mut state.machine_mut(m).kept {
                    kept.rotation = Rotation::In;
                }
            }
            Action::Hold(m) => {
                if let Some(kept) = &mut state.machine_mut(m).kept {
                    kept.rotation = Rotation::Held;
                }
            }
            Action::GoOut(m) => {
                if let Some(kept) = &mut state.machine_mut(m).kept {
                    kept.rotation = Rotation::Out;
                }
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let unexplored: &[&str] = match self.run {
            Run::Main => &[SERVER_BUILD_OPENS, END_BEATS_LIVE, VERSION_REPEATS],
            Run::ServerBuilds => &[
                SELECTED_GRANT_OPENS,
                SELECTED_BUILD_RUNS,
                REPLAY_WITHIN_G_RUNS,
                REPICK_AFTER_G1_RUNS,
                KEPT_RESTARTS,
                KEPT_OUTLIVES_RULE,
                REMOVAL_STOPS_KEPT,
                END_BEATS_LIVE,
                VERSION_REPEATS,
            ],
            Run::BothEnds => &[SERVER_BUILD_OPENS, VERSION_REPEATS],
            Run::Repeats => &[
                SELECTED_GRANT_OPENS,
                REPLAY_WITHIN_G_RUNS,
                END_BEATS_LIVE,
                SERVER_BUILD_OPENS,
            ],
        };
        let mut properties = vec![
            Property::always(SECRETS_ONLY_SIGNED, |_, state: &State| !state.broke.secrets),
            Property::always(RUN_ONLY_NAMED, |_, state: &State| !state.broke.run),
            Property::always(NO_CROSS_GENERATION, |_, state: &State| {
                !state.broke.generation
            }),
            Property::always(NO_SHARED_CACHE, |_, state: &State| !state.broke.cache),
            Property::always(TRUST_AND_FLOOR_LIVE, |_, state: &State| !state.broke.trust),
            Property::always(CHECKED_OUT_IS_SIGNED, |_, state: &State| {
                !state.broke.checkout
            }),
            Property::always(ENDED_STAYS_ENDED, |_, state: &State| !state.broke.ended),
            Property::always(KEPT_KEEPS_STARTING, |_, state: &State| !state.broke.kept),
            Property::always(ONLY_SERVED_REPEATS, |_, state: &State| !state.broke.repeat),
            Property::sometimes(SELECTED_GRANT_OPENS, |_, state: &State| {
                state.took == Some(Took::SelectedGrant)
            }),
            Property::sometimes(SELECTED_BUILD_RUNS, |_, state: &State| {
                state.took == Some(Took::SelectedRun)
            }),
            Property::sometimes(REPLAY_WITHIN_G_RUNS, |_, state: &State| {
                state.took == Some(Took::Replay)
            }),
            Property::sometimes(REPICK_AFTER_G1_RUNS, |_, state: &State| {
                state.took == Some(Took::Repick)
            }),
            Property::sometimes(KEPT_RESTARTS, |_, state: &State| {
                state.took == Some(Took::KeptRestart)
            }),
            Property::sometimes(KEPT_OUTLIVES_RULE, |_, state: &State| {
                state.took == Some(Took::KeptPastRule)
            }),
            Property::sometimes(VERSION_REPEATS, |_, state: &State| {
                state.took == Some(Took::Repeated)
            }),
            Property::sometimes(REMOVAL_STOPS_KEPT, |_, state: &State| {
                state.took == Some(Took::KeptRefused)
            }),
            Property::sometimes(END_BEATS_LIVE, |_, state: &State| {
                state.took == Some(Took::EndBeatsLive)
            }),
            Property::sometimes(SERVER_BUILD_OPENS, |_, state: &State| {
                state.took == Some(Took::ServerBuilt)
            }),
        ];
        properties.retain(|property| !unexplored.contains(&property.name));
        properties
    }
}

const SECRETS_ONLY_SIGNED: &str = "a grant opens a producer's secrets only for the head, or for \
     a commit a trusted, unretired S names for that producer under the Machine's current \
     generation and body";
const RUN_ONLY_NAMED: &str =
    "a Container runs a commit that isn't a head build only for a Service an S lists";
const NO_CROSS_GENERATION: &str =
    "no build of one generation opens or first runs under another, nor below a Machine's mark";
const NO_SHARED_CACHE: &str = "a build of a commit other than the head never shares the head \
     builds' cache scope";
const TRUST_AND_FLOOR_LIVE: &str = "S opens or starts nothing on a Machine that learned its \
     signer's removal or a floor above it";
const CHECKED_OUT_IS_SIGNED: &str =
    "a granted build checks out the head or a commit a person signed";
const ENDED_STAYS_ENDED: &str = "a Machine that saw the rule end grants nothing and runs \
     nothing but copies of what ran before";
const KEPT_KEEPS_STARTING: &str = "a copy that ran starts again unless S's signer is removed or \
     its Service's floor passed it";
const ONLY_SERVED_REPEATS: &str =
    "with nothing signed, a Machine copies only a version some Machine runs in rotation";
const KEPT_OUTLIVES_RULE: &str = "a kept Container starts again after its rule was signed again \
     or ended";
const VERSION_REPEATS: &str = "a version in rotation gets another copy after its rule ended";
const SELECTED_GRANT_OPENS: &str = "a selected build of P gets web's secrets";
const SELECTED_BUILD_RUNS: &str = "a Container runs a selected build of P, checked online";
const REPLAY_WITHIN_G_RUNS: &str = "a VerifiedBuild of S's claim starts a Container within g";
const REPICK_AFTER_G1_RUNS: &str = "a re-pick of P after g+1 starts a Container";
const KEPT_RESTARTS: &str = "a kept Container under S starts again after a crash";
const END_BEATS_LIVE: &str =
    "a Machine that marked generation 2's end refuses its live body signed beside it";
const SERVER_BUILD_OPENS: &str = "a Server build of the head under the rule gets its secrets";
const REMOVAL_STOPS_KEPT: &str = "a kept start under S is refused once the Machine learned the \
     signer's removal";

fn story(model: &SelectedCommit, path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut before: Option<(&State, Action)> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = match before {
            None => "start: S1 signed for web and worker at P under body A, generation 1; the \
                 head is P"
                .to_owned(),
            Some((last, action)) => reads_as(model, last, action),
        };
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    head={:?} next signed={} end signed={} S2={} K={} forgot={:?} M1={} M2={} receipts={:?} broke={:?}",
            state.head(),
            state.next_signed,
            state.end_signed,
            state.repicked,
            if state.removed { "removed" } else { "trusted" },
            state.forgot,
            machine_words(state, M::One),
            machine_words(state, M::Two),
            state.receipts,
            state.broke,
        );
        before = action.map(|action| (state, action));
    }
    story
}

fn machine_words(state: &State, m: M) -> String {
    let machine = state.machine(m);
    format!(
        "(mark {:?}, knows removal {}, knows forget {}, kept {:?})",
        machine.mark, machine.knows_removal, machine.knows_forget, machine.kept
    )
}

fn reads_as(model: &SelectedCommit, last: &State, action: Action) -> String {
    let answer = |result: Result<String, Why>| match result {
        Ok(ok) => ok,
        Err(why) => format!("refused: {why:?}"),
    };
    let under = if model.broken == Broken::default() {
        ""
    } else {
        " (under Broken)"
    };
    match action {
        Action::Push => "a push moves the branch head to H".to_owned(),
        Action::Approve(body) => format!("approver: signs generation 2, {body:?}"),
        Action::Repick => "person: picks P again, S2 under Next".to_owned(),
        Action::Remove => "remover: untrusts K, S's signer".to_owned(),
        Action::Forget(service) => format!("a forget raises {service:?}'s floor"),
        Action::Learn(m, fact) => format!("{m:?} learns the {fact:?}"),
        Action::Crash(m) => format!("{m:?} stops its kept Container"),
        Action::Grant(ask) => {
            let result = model.admit_rule_grant(&mut last.clone(), ask);
            format!(
                "Cloud: asks {:?}'s admit_rule_grant for {:?}'s build of input {:?} under rule {:?} with {:?}{under}: {}",
                ask.machine,
                ask.service,
                ask.input,
                ask.rule,
                ask.authority,
                answer(result.map(|cache| format!(
                    "secrets open{}",
                    if cache {
                        ", with the head cache scope"
                    } else {
                        ""
                    }
                )))
            )
        }
        Action::ServerBuild(ask) => {
            let result = model.admit_server_build(&mut last.clone(), ask);
            format!(
                "Cloud: asks {:?}'s check_rule_build for {:?}'s Server build of input {:?} under rule {:?} with {:?}{under}: {}",
                ask.machine,
                ask.service,
                ask.input,
                ask.rule,
                ask.authority,
                answer(result.map(|()| "secrets open".to_owned()))
            )
        }
        Action::Create(ask) => {
            let result = model.admit_rule_deploy(&mut last.clone(), ask);
            format!(
                "Cloud: asks {:?}'s admit_rule_deploy for {:?} under rule {:?} on {:?}{under}: {}",
                ask.machine,
                ask.service,
                ask.rule,
                ask.evidence,
                answer(result.map(|(claim, _)| format!("it runs {:?}", claim.commit)))
            )
        }
        Action::KeptStart(m) => format!(
            "Cloud: starts {m:?}'s kept Container, Standing::admits{under}: {}",
            answer(
                model
                    .admit_kept(last, m)
                    .map(|version| format!("it runs {version:?}"))
            )
        ),
        Action::Repeat(m, version) => format!(
            "Cloud: asks {m:?} for another copy of {version:?}, nothing signed{under}: {}",
            answer(
                model
                    .admit_repeat(last, m, version)
                    .map(|_| "it runs".to_owned())
            )
        ),
        Action::GoIn(m) => format!("{m:?}'s copy goes In"),
        Action::Hold(m) => format!("a run holds {m:?}'s copy"),
        Action::GoOut(m) => format!("{m:?}'s copy goes Out"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use stateright::Checker;

    use super::*;
    use crate::harness::{Narrated, breaks, check, last};

    impl Narrated for SelectedCommit {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(self, path)
        }
    }

    fn code() -> SelectedCommit {
        without(Broken::default())
    }

    const fn without(broken: Broken) -> SelectedCommit {
        SelectedCommit {
            broken,
            run: Run::Main,
        }
    }

    const fn with_server_builds(broken: Broken) -> SelectedCommit {
        SelectedCommit {
            broken,
            run: Run::ServerBuilds,
        }
    }

    #[test]
    fn the_gates_keep_a_pick_to_what_was_signed() {
        let started = Instant::now();
        let checker = check(code());
        println!(
            "{} states in {:?}",
            checker.unique_state_count(),
            started.elapsed()
        );
        checker.assert_properties();
    }

    #[test]
    fn an_end_beats_a_live_body_at_its_generation() {
        let checker = check(SelectedCommit {
            broken: Broken::default(),
            run: Run::BothEnds,
        });
        println!("both ends: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn a_server_build_opens_only_the_head() {
        let checker = check(with_server_builds(Broken::default()));
        println!("server builds: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    const fn with_repeats(broken: Broken) -> SelectedCommit {
        SelectedCommit {
            broken,
            run: Run::Repeats,
        }
    }

    #[test]
    fn a_version_in_rotation_gets_more_copies_with_nothing_signed() {
        let checker = check(with_repeats(Broken::default()));
        println!("repeats: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn a_copy_only_repeats_what_serves() {
        for broken in [
            Broken {
                repeats_any_rotation: true,
                ..Broken::default()
            },
            Broken {
                repeats_held: true,
                ..Broken::default()
            },
            Broken {
                repeats_stopped: true,
                ..Broken::default()
            },
            Broken {
                repeats_any_version: true,
                ..Broken::default()
            },
        ] {
            breaks(with_repeats(broken), ONLY_SERVED_REPEATS);
        }
    }

    #[test]
    fn a_repeat_rechecks_s() {
        let broken = Broken {
            kept_start_skips_selected: true,
            ..Broken::default()
        };
        breaks(with_repeats(broken), TRUST_AND_FLOOR_LIVE);
    }

    #[test]
    fn a_kept_start_that_reads_the_mark_loses_a_copy_that_ran() {
        let broken = Broken {
            kept_start_reads_mark: true,
            ..Broken::default()
        };
        breaks(without(broken), KEPT_KEEPS_STARTING);
    }

    #[test]
    fn a_grant_checks_the_producer_s_names() {
        let broken = Broken {
            no_service_check: true,
            ..Broken::default()
        };
        let path = breaks(without(broken), SECRETS_ONLY_SIGNED);
        assert!(path.iter().any(|(_, action)| matches!(
            action,
            Some(Action::Grant(Grant {
                service: Service::Api,
                authority: Authority::Selected(_),
                ..
            }))
        )));
    }

    #[test]
    fn a_create_checks_the_consumer_s_names() {
        let broken = Broken {
            no_consumer_check: true,
            ..Broken::default()
        };
        let path = breaks(without(broken), RUN_ONLY_NAMED);
        assert!(path.iter().any(|(_, action)| matches!(
            action,
            Some(Action::Create(Create {
                service: Service::Cron,
                ..
            }))
        )));
    }

    #[test]
    fn a_grant_checks_s_before_secrets_open() {
        let broken = Broken {
            create_only: true,
            ..Broken::default()
        };
        breaks(without(broken), SECRETS_ONLY_SIGNED);
    }

    #[test]
    fn s_binds_the_rule_body() {
        let broken = Broken {
            no_body_hash: true,
            ..Broken::default()
        };
        let path = breaks(without(broken), SECRETS_ONLY_SIGNED);
        assert!(
            path.iter().any(|(_, action)| matches!(
                action,
                Some(Action::Grant(Grant { rule: Body::B, .. }))
            ))
        );
    }

    #[test]
    fn a_verified_build_stays_in_its_generation() {
        let broken = Broken {
            mac_crosses_generations: true,
            ..Broken::default()
        };
        let path = breaks(without(broken), NO_CROSS_GENERATION);
        assert!(path.iter().any(|(_, action)| matches!(
            action,
            Some(Action::Create(Create {
                evidence: Evidence::Verified(_),
                ..
            }))
        )));
    }

    #[test]
    fn the_checked_out_commit_is_the_one_s_names() {
        let broken = Broken {
            sha_as_commit: true,
            ..Broken::default()
        };
        let path = breaks(without(broken), CHECKED_OUT_IS_SIGNED);
        assert!(path.iter().any(|(state, action)| matches!(
            action,
            Some(Action::Grant(Grant {
                authority: Authority::Selected(_),
                input,
                ..
            })) if *input != state.head() && *input != Commit::P
        )));
    }

    #[test]
    fn a_picked_build_never_shares_the_head_cache() {
        let broken = Broken {
            cache_on: true,
            ..Broken::default()
        };
        breaks(without(broken), NO_SHARED_CACHE);
    }

    #[test]
    fn a_kept_start_rechecks_s() {
        let broken = Broken {
            kept_start_skips_selected: true,
            ..Broken::default()
        };
        let path = breaks(without(broken), TRUST_AND_FLOOR_LIVE);
        assert!(matches!(path.last(), Some((_, None))));
        assert!(
            path.iter()
                .any(|(_, action)| matches!(action, Some(Action::KeptStart(_))))
        );
    }

    #[test]
    fn an_ended_rule_grants_nothing() {
        let broken = Broken {
            ended_unchecked: true,
            ..Broken::default()
        };
        let path = breaks(without(broken), ENDED_STAYS_ENDED);
        assert!(last(&path).end_signed);
    }

    #[test]
    fn a_server_build_refuses_a_pick() {
        let broken = Broken {
            server_build_takes_pick: true,
            ..Broken::default()
        };
        let path = breaks(with_server_builds(broken), SECRETS_ONLY_SIGNED);
        assert!(path.iter().any(|(_, action)| matches!(
            action,
            Some(Action::ServerBuild(Grant {
                authority: Authority::Selected(_),
                ..
            }))
        )));
    }
}
