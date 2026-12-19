//! A person's pick of an older commit (`SelectedCommit`, `CommitAuthority::Selected`)
//! against two Machines' gates and a breached Cloud that presents any rule, pick, claim,
//! VerifiedBuild or commit it has stored, to any Service on any Machine, in any order.
//!
//! The gates are restated by hand, each from the code it names:
//!
//! - Cloud's `Grant`: `admit_grant` restates `LocalMachine::admit_rule_grant`
//!   (ployzd-core's machine/local_machine/rule_grant.rs), with the pick's floor and the
//!   spend in `ConsumptionLog::consume_rule_proof` (consumption.rs), and the cache in
//!   `cache_scope` (ployz's handlers/build/rule.rs, called from `built_under_rule` in
//!   handlers/build.rs) and `AutoDeployRule::build_policy` (ployz-authority's
//!   authority/rule.rs).
//! - Cloud's `ServerBuild`: `admit_server_build` restates `LocalMachine::check_rule_build`
//!   (rule_deploy.rs), called from build/source.rs and `still_approved` in ployzd-core's
//!   build.rs, then the branch-head check in build/source.rs, and `SealingKey::rule_built`
//!   (sealing_key.rs), which issues a VerifiedBuild of what the Server built.
//! - Cloud's `Create`: `admit_create` restates `admit_rule_deploy` and
//!   `rule_deploy_admitted` (rule_deploy.rs) with `AutoDeployRule::verify_creation`,
//!   `rule_floor`, `issued_floor`, and `holds` and `issue` over `VerifiedBuild::input`.
//! - Cloud's `KeptStart`: `admit_kept` restates `Standing::admits` on `AdmittedBy::Rule`
//!   and its `selected: KeptSelected` (admission.rs).
//! - `verify_selected` restates `AutoDeployRule::verify_selected` (rule.rs), its signer
//!   trusted for `Ask::Selected` (trusted_key.rs, scope.rs).
//! - `mark_rule` restates `ConsumptionLog::mark_rule` and `check_mark` (consumption.rs) and
//!   calls `ployz_decide::rule_mark::Mark`.
//! - The approver signs generation 2, a live body, its end, or both; the person picks P
//!   again under Next; the remover untrusts K; a forget raises `web`'s floor; each Machine
//!   learns those on its own, and crashes.

use std::{collections::BTreeSet, fmt::Write as _};

use ployz_decide::rule_mark::Mark;
use stateright::{Model, Property};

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
    service: Service,
    rule: Body,
    selected: Sel,
    running: bool,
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
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Took {
    SelectedGrant,
    SelectedRun,
    Replay,
    Repick,
    KeptRestart,
    KeptRefused,
    EndBeatsLive,
    ServerBuilt,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    pushed: bool,
    /// The approver signed Next, generation 2's live body.
    approved: Option<Body>,
    /// The approver signed generation 2's end.
    ended: bool,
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
        self.ended && self.machine(m).mark == Some(Body::Ended.mark())
    }

    fn mark_generation(&self, m: M) -> u8 {
        self.machine(m).mark.map_or(0, |mark| {
            u8::try_from(mark.generation).expect("a model generation")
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
    ended_unchecked: bool,
    server_build_takes_pick: bool,
}

#[derive(Clone, Copy, Debug)]
struct SelectedCommit {
    broken: Broken,
    run: Run,
}

/// Which steps a check explores. Each addition beside every other step takes many minutes,
/// so each runs apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Run {
    /// Grants, creates and kept starts on both Machines; the approver signs generation 2's
    /// live body or its end.
    Main,
    /// Server builds in place of grants and creates. A Server build's VerifiedBuild is of
    /// the head, which an online create of P already receipts.
    ServerBuilds,
    /// The approver signs both the live body and the end, and only `M::One` is asked.
    BothEnds,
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

    fn admit_grant(&self, state: &mut State, ask: Grant) -> Result<bool, Why> {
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

    fn admit_create(&self, state: &mut State, ask: Create) -> Result<(Receipt, u8), Why> {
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

    fn admit_kept(&self, state: &State, m: M) -> Result<Kept, Why> {
        let Some(kept) = state.machine(m).kept.filter(|kept| !kept.running) else {
            return Err(Why::NothingKept);
        };
        let checks_selected = !self.broken.kept_start_skips_selected;
        if checks_selected && !state.trusts(m) {
            return Err(Why::Untrusted);
        }
        if !state
            .machine(m)
            .mark
            .is_some_and(|mark| mark.admits(kept.rule.generation().into()))
        {
            return Err(Why::Generation);
        }
        if state.retired(m, Statement::Rule(kept.rule), kept.service) {
            return Err(Why::Floor);
        }
        if checks_selected && state.retired(m, Statement::Selected(kept.selected), kept.service) {
            return Err(Why::Floor);
        }
        Ok(kept)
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
        replay: bool,
    ) {
        let head = state.head();
        let named = state
            .signed()
            .any(|sel| sel.runs(service) && sel.commit() == claim.commit);
        let head_build = replay && claim.authority == Authority::Head;
        let run = claim.commit == head || head_build || named;
        let mark = state.mark_generation(m);
        let generation = built == mark && claim.rule.generation() == mark;
        let trust = match claim.authority {
            Authority::Head => true,
            Authority::Selected(sel) => state.stands(m, sel, service),
        };
        let ended = !state.ended_on(m);
        let broke = &mut state.broke;
        broke.run |= !run;
        broke.generation |= !generation;
        broke.trust |= !trust;
        broke.ended |= !ended;
    }

    fn steps(state: &State, run: Run) -> Vec<Action> {
        let server_builds = run == Run::ServerBuilds;
        let mut actions = Vec::new();
        if !state.pushed {
            actions.push(Action::Push);
        }
        let both = run == Run::BothEnds;
        if state.approved.is_none() && (both || !state.ended) {
            actions.push(Action::Approve(Body::Next));
        }
        if !state.ended && (both || state.approved.is_none()) {
            actions.push(Action::Approve(Body::Ended));
        }
        if state.approved == Some(Body::Next) && !state.repicked {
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
            .chain(state.approved)
            .chain(state.ended.then_some(Body::Ended))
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
}

impl Model for SelectedCommit {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            pushed: false,
            approved: None,
            ended: false,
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
            Action::Approve(Body::Ended) => state.ended = true,
            Action::Approve(body) => state.approved = Some(body),
            Action::Repick => state.repicked = true,
            Action::Remove => state.removed = true,
            Action::Forget(service) => {
                state.forgot = Some(Forgot {
                    service,
                    next: state.approved.is_some() || state.ended,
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
                if let Ok(cache) = self.admit_grant(&mut state, ask) {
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
                if let Ok((claim, built)) = self.admit_create(&mut state, ask) {
                    let replay = matches!(ask.evidence, Evidence::Verified(_));
                    Self::started(
                        &mut state,
                        (ask.machine, ask.service),
                        (claim, built),
                        replay,
                    );
                    if !replay && claim.commit == Commit::P {
                        state.receipts.insert(claim);
                    }
                    if let Authority::Selected(selected) = claim.authority {
                        state.machine_mut(ask.machine).kept = Some(Kept {
                            service: ask.service,
                            rule: claim.rule,
                            selected,
                            running: true,
                        });
                        state.took = Some(match (selected, replay) {
                            (Sel::S1, false) => Took::SelectedRun,
                            (Sel::S1, true) => Took::Replay,
                            (Sel::S2, _) => Took::Repick,
                        });
                    }
                }
            }
            Action::KeptStart(m) => match self.admit_kept(&state, m) {
                Ok(kept) => {
                    let claim = Receipt {
                        rule: kept.rule,
                        commit: kept.selected.commit(),
                        authority: Authority::Selected(kept.selected),
                    };
                    Self::started(
                        &mut state,
                        (m, kept.service),
                        (claim, kept.rule.generation()),
                        true,
                    );
                    if let Some(kept) = &mut state.machine_mut(m).kept {
                        kept.running = true;
                    }
                    state.took = Some(Took::KeptRestart);
                }
                Err(Why::Untrusted) => state.took = Some(Took::KeptRefused),
                Err(_) => {}
            },
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let unexplored: &[&str] = match self.run {
            Run::Main => &[SERVER_BUILD_OPENS, END_BEATS_LIVE],
            Run::ServerBuilds => &[
                SELECTED_GRANT_OPENS,
                SELECTED_BUILD_RUNS,
                REPLAY_WITHIN_G_RUNS,
                REPICK_AFTER_G1_RUNS,
                KEPT_RESTARTS,
                REMOVAL_STOPS_KEPT,
                END_BEATS_LIVE,
            ],
            Run::BothEnds => &[SERVER_BUILD_OPENS],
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
    "no build of one generation opens or runs under another, nor below a Machine's mark";
const NO_SHARED_CACHE: &str = "a build of a commit other than the head never shares the head \
     builds' cache scope";
const TRUST_AND_FLOOR_LIVE: &str = "S opens or starts nothing on a Machine that learned its \
     signer's removal or a floor above it";
const CHECKED_OUT_IS_SIGNED: &str =
    "a granted build checks out the head or a commit a person signed";
const ENDED_STAYS_ENDED: &str = "a Machine that saw the rule end grants and starts nothing";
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
            "{n:2}. {what}\n    head={:?} approved={:?} ended={} S2={} K={} forgot={:?} M1={} M2={} receipts={:?} broke={:?}",
            state.head(),
            state.approved,
            state.ended,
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
        Action::Crash(m) => format!("{m:?} crashes, stopping its kept Container"),
        Action::Grant(ask) => {
            let result = model.admit_grant(&mut last.clone(), ask);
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
            let result = model.admit_create(&mut last.clone(), ask);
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
            answer(model.admit_kept(last, m).map(|kept| format!(
                "it runs {:?} for {:?}",
                kept.selected.commit(),
                kept.service
            )))
        ),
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

    /// With the live body and the end both signed at generation 2, the end beats the live
    /// body on a Machine that marked it, and every property holds.
    #[test]
    fn an_end_beats_a_live_body_at_its_generation() {
        let checker = check(SelectedCommit {
            broken: Broken::default(),
            run: Run::BothEnds,
        });
        println!("both ends: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// Server builds keep every property: a pick is refused and a head build checks the
    /// branch head.
    #[test]
    fn a_server_build_opens_only_the_head() {
        let checker = check(with_server_builds(Broken::default()));
        println!("server builds: {} states", checker.unique_state_count());
        checker.assert_properties();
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
        assert!(last(&path).ended);
    }

    /// A Server build refuses a pick in `verify_authority`: one that took it would open
    /// a producer's secrets for whatever commit Cloud names.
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
