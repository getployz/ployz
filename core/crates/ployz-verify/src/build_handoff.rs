//! A Git build handed to a GitHub Actions run, between Cloud's walk that follows the run and
//! the runner that checks in for its Build Grant. Code is cited by symbol path; a bare
//! `store-github-builds.server.ts::name` is in `dashboard/src/modules/config-store/`.
//!
//! The actors, each its own process:
//! - **Cloud's walk.** Cloud's worker runs the Inngest function `run-store-deployment`, and
//!   `store-deployment.inngest.ts::walkGithub` runs
//!   one `github-open` step, one wait and one `github-check` step per look. Each check step runs
//!   `checkStoreGithubBuild`. Its `store.githubFinish` (`store-github-builds.server.ts::checkStoreGithubBuild::finish`) calls the Store through
//!   the native SDK in the worker's own process (`ployz_sdk::config_store::ConfigStore::github_finish`),
//!   so `github_finish` and `inspect_grant` run there too
//!   (`ployz_client::sdk::github_build::github_finish`, `ployz_client::sdk::github_build::inspect_grant`).
//! - **The runner.** A GitHub Actions job. Its check-in and its Build Steps reports are HTTP
//!   requests that Cloud web serves (`store-github-builds.server.ts::checkInStoreGithubBuild`, `store-github-builds.server.ts::recordStoreGithubBuildSteps`), and each calls the Store through the
//!   native SDK in Cloud web's process: `ployz_client::sdk::github_build::github_check_in`
//!   and `ployz_client::sdk::github_build::github_report`. The report
//!   handler then calls `githubFinish` itself.
//! - **A user** who cancels the Deployment. Cloud web commits the Store's cancel, which ends
//!   its GitHub builds in the same write and owes each dispatched run a cancel
//!   (`ployz_store::deployment::lifecycle::cancel`, `ployz_store::build::end_github_builds`),
//!   and its `afterWrite` cancels what that write owed (`config-store.server.ts::afterWrite`).
//! - **GitHub**, which ends the run once its job exits or Cloud cancelled it, and sends the
//!   `workflow_run` webhook (`dashboard/src/routes/api/github/-webhook.handler.ts::handleGithubWebhookRequest`).
//! - **The Deployment runner** on the Deployment's Servers, which reports a build it runs
//!   through `ployz_store::deployment::record::record`. Its
//!   `run-deployment` step runs once every walk returned
//!   (`store-deployment.inngest.ts::createRunStoreDeployment`).
//! - **The Store**, Postgres. Each write runs in one transaction that first locks the
//!   Deployment's Environment row (`deployment::locked`, `ployz_store::deployment::locked`;
//!   `ployz_store::scope::lock_all`) and then re-reads the build. Writers run read
//!   committed (`ployz_store::storage::pg::begin`), so each write sees every
//!   write committed before it took the lock, and each model write is one atomic step.
//!
//! The start limit's look reads the build with no grant and calls
//! `finish("start_limit")`. The run's check-in can commit before `github_finish`
//! re-reads the build. At the start limit
//! `github_finish` issues only `GithubEnd::Unstarted`, whose guard
//! (`ployz_store::build::github_end`) refuses it once a check-in committed, and
//! `github_finish` then answers Waiting.
//! Cloud cancels the run only when the settle owed it a cancel in its own write
//! (`ployz_store::build::github_settle`), so a run that checked in keeps its build and the
//! walk goes on to its next look. `Broken::start_limit_reads_the_grant` is the code before
//! the look was passed, `github_finish(timed_out=true)`: it settled such a run Skipped "the run
//! ran out of time", or Failed when the grant's Machine couldn't be reached, and Cloud cancelled
//! it after it got its Build Grant and build secrets.
//!
//! The model starts from two `github-start` steps. On the first try, `githubDispatched`
//! committed the run and answered (`store-github-builds.server.ts::startStoreGithubBuilds`).
//! On the retry, the first try's `githubDispatched` timed out, so the start handed its record
//! to a step of its own, which Inngest runs again: GitHub may have taken the run, so it is never
//! asked for again, and Cloud keeps the run (`store-deployment.inngest.ts::startGithubBuilds`).
//! The timed-out call keeps running (`ployz_client::sdk::store_call::bounded`), so its write
//! (`Who::Delayed`) can commit at any step after: before the retry's own write of the same run,
//! or never in time. `github_dispatched` answers Held to a write of the run that already holds
//! the build, so either write committing hands the build to the one run, and the walk follows
//! it whichever commits first. A refused write means the build no longer waits for the run:
//! the Store owes the run its cancel, which `recordRun` makes, and the retry reads the build
//! again (`store-github-builds.server.ts::recordStoreGithubBuild`), following whatever run
//! holds it. A start step whose answer Inngest lost records each build before asking for the
//! next, so its re-run's first read follows every run it asked for: the first try's state.
//! `Broken::start_leaves_held_run` refuses the run that already holds the build and answers
//! `done` without the second read, so the walk returns while the run holds the build.
//!
//! The Deployment runner's report on the build goes through `record`
//! (`ployz_store::build::record`), which refuses a build a GitHub run holds or
//! ended. The runner then stops, Cloud reads the
//! conflict as nothing to run
//! (`store-deployment.server.ts::runStoreDeployment`), and the Deployment
//! lapses Unknown. `Broken::record_ignores_github` drops that guard: a Server then builds what
//! the run holds.

use std::fmt::Write as _;

use ployz_decide::github_build::{
    self as real, EndKind, EndedRun, First, GithubLook, Hold, Target, github_check_in_holds,
    github_end_holds,
};
use stateright::{Model, Property};

use crate::harness::{self, everywhere, took};

/// The most looks the walk takes (`store-deployment.inngest.ts::walkGithub`).
const MAX_CHECKS: u8 = 3;
/// How many times Inngest runs a failed step again (`retries: 2`,
/// `store-deployment.inngest.ts::createRunStoreDeployment`).
const RETRIES: u8 = 2;

/// A GitHub run. The model runs one, `RUN`; a test builds a row held by another.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Run(u8);

const RUN: Run = Run(0);

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Commit {
    Frozen,
    Moved,
}

/// The check-in request whose mint a grant came from: the job's, or a second request of the
/// same run, which only the two-request lift sends.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Request {
    Job,
    Again,
}

/// `ployz_store::build::BuildStatus`. Reused is only written before a
/// run is dispatched, which the model starts after.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Status {
    Pending,
    Building,
    Built,
    Failed,
}

/// `RunEnd`, the final report's end (`ployz_store::build::RunEnd`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum RunEnd {
    Built,
    Failed,
}

/// `ployz_store::build::GithubHold`. A check-in's grant and time
/// are one `ployz_store::build::Started`, written only by
/// `ployz_store::build::github_check_in`, so one field stands for
/// both. `received` decides nothing but a report's own skip, so it is left out.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Github {
    run: Run,
    grant: Option<Request>,
    ended: Option<RunEnd>,
}

/// The build's `config_build` row: `status`, `github`, and whether `github_skipped` is set.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Row {
    status: Status,
    github: Option<Github>,
    skipped: bool,
}

impl Row {
    /// `ployz_store::build::BuildRow::building_on`.
    fn building_on(self, run: Run) -> Option<Github> {
        self.github
            .filter(|github| self.status == Status::Building && github.run == run)
    }

    /// How far `run` got, as the Store's `GithubHold::hold` reads it.
    fn hold(self, run: Run) -> Option<Hold> {
        self.building_on(run)
            .map(|github| match (github.grant, github.ended) {
                (None, _) => Hold::Dispatched,
                (Some(_), None) => Hold::CheckedIn,
                (Some(_), Some(_)) => Hold::Reported,
            })
    }

    /// Whether `run` holds the build with a committed check-in.
    fn started_on(self, run: Run) -> bool {
        self.building_on(run)
            .is_some_and(|github| github.grant.is_some())
    }
}

/// The Deployment's status, as the walk (`ployz_client::sdk::github_build::github_check_in`) and `github_check_in`'s guard
/// (`ployz_store::build::github_check_in`) read it. The walk runs before the runner claims
/// the Deployment (`store-deployment.inngest.ts::createRunStoreDeployment`), so it is queued until a user cancels it.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Deployment {
    Queued,
    /// `cancel` turned a queued Deployment Cancelled
    /// (`deployment::cancel`, core/crates/ployz-store/src/deployment/lifecycle.rs).
    Cancelled,
}

/// Why a build failed or was passed on, as the message the Store records says.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Why {
    /// `Why::RanOutOfTime` in `ployz-decide`.
    RanOutOfTime,
    /// `Why::EndedWithoutPushing` in `ployz-decide`.
    EndedWithoutPushing,
    /// `Why::NoRunnerInTime` in `ployz-decide`.
    NoRunnerInTime,
    /// `Why::EndedBeforeStart` in `ployz-decide`.
    EndedBeforeStart,
    /// `OLD_MINT_SKIPS` in `ployz-decide`.
    OldMint,
    /// `Why::StepFailed` in `ployz-decide`.
    StepFailed,
    /// `Why::Unreachable` in `ployz-decide`.
    Unreachable,
    /// `Why::Refused` in `ployz-decide`: the Machine's refusal.
    Refused,
    /// `CANCELLED` in `ployz-decide` (`ployz_store::build::end_github_builds`).
    Cancelled,
}

impl Why {
    /// The sentence the Store records, which the real [`real::Why`] says for the ones
    /// `github_finish` ends a build with.
    fn message(self) -> String {
        match self {
            Self::RanOutOfTime => real::Why::RanOutOfTime.message().to_owned(),
            Self::EndedWithoutPushing => real::Why::EndedWithoutPushing.message().to_owned(),
            Self::NoRunnerInTime => real::Why::NoRunnerInTime.message().to_owned(),
            Self::EndedBeforeStart => real::Why::EndedBeforeStart.message().to_owned(),
            Self::StepFailed => real::Why::StepFailed.message().to_owned(),
            Self::Unreachable => real::Why::Unreachable.message().to_owned(),
            Self::OldMint => real::OLD_MINT_SKIPS.to_owned(),
            Self::Refused => "<the Machine's refusal>".to_owned(),
            Self::Cancelled => real::CANCELLED.to_owned(),
        }
    }

    /// The model's name for what `github_finish` ends a build with.
    fn of(why: &real::Why) -> Self {
        match why {
            real::Why::RanOutOfTime => Self::RanOutOfTime,
            real::Why::EndedWithoutPushing => Self::EndedWithoutPushing,
            real::Why::NoRunnerInTime => Self::NoRunnerInTime,
            real::Why::EndedBeforeStart => Self::EndedBeforeStart,
            real::Why::StepFailed => Self::StepFailed,
            real::Why::Unreachable => Self::Unreachable,
            real::Why::Refused(_) => Self::Refused,
        }
    }
}

/// `ployz_store::build::GithubEnd`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum End {
    Built,
    Failed(Why),
    Skipped(Why),
    Unstarted(Why),
}

impl std::fmt::Display for End {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Built => formatter.write_str("Built"),
            Self::Failed(why) => write!(formatter, "Failed \"{}\"", why.message()),
            Self::Skipped(why) => write!(formatter, "Skipped \"{}\"", why.message()),
            Self::Unstarted(why) => write!(formatter, "Unstarted \"{}\"", why.message()),
        }
    }
}

/// The look as Cloud passes it to `githubFinish` (`code`): the budget (`store-github-builds.server.ts::checkStoreGithubBuild`), the start
/// limit, or a run that ended (and the report's own at `store-github-builds.server.ts::recordStoreGithubBuildSteps`).
fn code(look: GithubLook) -> &'static str {
    match look {
        GithubLook::Budget => "budget",
        GithubLook::StartLimit => "start_limit",
        GithubLook::Ended => "ended",
    }
}

/// What `inspect_grant` read on the grant's Machine (`GrantRead` in
/// core/crates/ployz-decide/src/github_build.rs).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum GrantRead {
    /// `Pushed`: what the Machine received, read from the model's `pushed` while the Machine
    /// still holds the grant. Once it lost the grant (`lost`), `inspect` answers NotFound
    /// whatever was pushed (`ployzd_core::management::build_grant::BuildGrants::inspect`), which
    /// reads as nothing pushed (`ployz_client::sdk::github_build::grant_read`).
    Pushed,
    /// `Refused`: the Machine belongs to another Cluster or refused the read (`ployz_client::sdk::github_build::inspect_grant`, `ployz_client::sdk::github_build::grant_read`).
    Refused,
    /// `Unreachable`: no connection names the Machine, the dial failed, or the read failed
    /// without a refusal (`ployz_client::sdk::github_build::inspect_grant`, `ployz_client::sdk::github_build::grant_read`).
    Unreachable,
}

/// What the Machine's mint answered (`ployz_client::sdk::github_build::mint`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mint {
    /// `Ok(Some(..))`: a grant, held on the Machine.
    Minted,
    /// `Ok(None)`: an old Action or Machine with a sealed value (`ployz_client::sdk::github_build::mint`).
    Old,
    /// `Err` from an enforcing Machine, which takes no build Cloud starts without a rule:
    /// the check-in ends the build Unstarted with the refusal, ignores whether that end
    /// was refused, and returns the error (`ployz_client::sdk::github_build::github_check_in`).
    Enforced,
    /// Any other `Err`: the Machine refused or couldn't be reached
    /// (`ployz_client::sdk::github_build::github_check_in`).
    Fails,
    Departing,
}

/// A digest for what the grant's Machine received: the model tracks only that it did.
fn digest() -> ployz_core::ImageDigest {
    ployz_core::ImageDigest::parse(format!("sha256:{}", "a".repeat(64)))
        .expect("a digest is sha256 and 64 hex")
}

/// A `github_finish` statement next (`github_finish` in core/crates/ployz-client/src/sdk/github_build.rs).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Finish {
    /// The re-read of the build, then `first` in `ployz-decide`.
    Read,
    /// `inspect_grant`, then `after_read` in `ployz-decide`, with the end the re-read found.
    Inspect { ended: Option<RunEnd> },
    /// `settle`'s `github_end`.
    Settle(End),
}

/// How `github_finish` returned.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Finished {
    /// `GithubFinish::Ended`, with `GithubSettled.owed`: the settle owed the run a cancel in
    /// its own write (`ployz_store::build::github_settle`), which only the budget's and the
    /// start limit's settles do.
    Ended { status: Status, owed: bool },
    /// `GithubFinish::Waiting`.
    Waiting,
    /// The Store's `conflict` from a settle that is not Unstarted, which `storeTry` fails with.
    Conflict,
}

/// Where a `github-check` step is in `checkStoreGithubBuild`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum At {
    /// `heldGithubBuild` is next (`store-github-builds.server.ts::checkStoreGithubBuild`).
    Read,
    /// The Deployment's read is next (`store-github-builds.server.ts::checkStoreGithubBuild`). `grant` and `ended` are what that step read.
    Deployment { grant: bool, ended: bool },
    /// `cancelStoreGithubBuilds`'s `githubStop`: one locked write
    /// (`ployz_store::build::github_stop`, `ployz_store::build::end_github_builds`).
    Stopping,
    /// `cancelStoreGithubBuilds`'s `cancelOwed`, for the runs the Deployment still owes
    /// (`store-github-builds.server.ts::cancelStoreGithubBuilds`).
    StopCancel,
    /// The cancel the budget's settle owed (`store-github-builds.server.ts::checkStoreGithubBuild`).
    BudgetCancel,
    /// `runEnded` is next: at `store-github-builds.server.ts::checkStoreGithubBuild` without a grant, and at its later call with one.
    AskingGithub { grant: bool },
    /// `store-github-builds.server.ts::checkStoreGithubBuild::finish`, called with `look`.
    Finishing { look: GithubLook, at: Finish },
    /// The cancel the start limit's settle owed (`store-github-builds.server.ts::checkStoreGithubBuild`). `waiting` is what
    /// the finish answered, which that step returns: only under `Broken::cancel_ignores_done`.
    LimitCancel { waiting: bool },
}

/// Where Cloud's walk is (`store-deployment.inngest.ts::walkGithub`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Walk {
    /// Inside the retried record step (`store-deployment.inngest.ts::startGithubBuilds`).
    Start(Start),
    /// `github-open-${check}` is next (`store-deployment.inngest.ts::walkGithub`).
    Open(u8),
    /// `github-wait-${check}` (`store-deployment.inngest.ts::walkGithub`), timing out at `until`.
    /// `woken`: the run's event came while it waited.
    Waiting {
        check: u8,
        until: Until,
        woken: bool,
    },
    Checking {
        check: u8,
        seen: Seen,
        attempt: u8,
        at: At,
    },
    /// `walkGithub` returned (`store-deployment.inngest.ts::walkGithub`).
    Done,
    /// A step failed with no retry left: the function fails, and its `onFailure` runs
    /// (`store-deployment.inngest.ts::createRunStoreDeployment`).
    GaveUp,
}

/// When a wait times out (`startLimitWait`, `store-deployment.inngest.ts`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Until {
    /// The start window's end, while the start limit's look is owed.
    WindowEnd,
    /// `START_LOOK_NOW`: the look is owed and its window ran out before the wait began.
    Now,
    /// `GITHUB_CHECK_INTERVAL`, once the start limit's look ran.
    Interval,
}

/// What a `github-check` step was given: whether its wait was woken, and `seen.startLimit`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Seen {
    woken: bool,
    start_limit: bool,
}

/// The retried record step's next statement (`store-github-builds.server.ts::recordStoreGithubBuild`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Start {
    /// `recordRun`'s `githubDispatched` for the same run the first try recorded, which
    /// `github_dispatched` (`ployz_store::build::github_dispatched`) answers Held when that
    /// run already holds the build, commits only for a waiting build of a Deployment in
    /// flight, and otherwise refuses while owing the run its cancel, which `recordRun` then
    /// makes.
    HandOff,
    /// `heldRun`'s read after a refused write: follow the run that holds the build, else
    /// return done.
    Reread,
}

/// What `github_dispatched` answered a write of `RUN`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Recorded {
    /// The build was waiting: it now holds `RUN`.
    Wrote,
    /// `RUN` already held the build: nothing changed.
    Held,
    /// The build no longer waits for `RUN`: refused, and the run owed its cancel.
    Refused,
}

/// A check-in request's next statement (`ployz_client::sdk::github_build::github_check_in`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum CheckIn {
    /// The pre-check passed; `mint` is next (`ployz_client::sdk::github_build::github_check_in`).
    Minting,
    MovingOn,
    /// The check-in's own `github_end` Unstarted is next: `OldMint` once `mint` answered
    /// None (`ployz_client::sdk::github_build::github_check_in`), or `Refused` once an
    /// enforcing Machine refused it.
    Unstarted(Why),
    /// A grant was minted; the Store's `github_check_in` is next (`ployz_client::sdk::github_build::github_check_in`).
    Committing,
}

/// Where the runner's job is.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Job {
    /// It has not checked in: its check-in's pre-check is next (`store-github-builds.server.ts::checkInStoreGithubBuild`,
    /// `ployz_client::sdk::github_build::github_check_in`).
    Queued,
    /// Inside its check-in request, which Cloud web serves.
    CheckingIn(CheckIn),
    /// Checked in, with its grant and secrets; it builds.
    Building,
    /// It pushed into the grant's Machine.
    Pushed,
    /// Its final Build Steps report is next (`store-github-builds.server.ts::recordStoreGithubBuildSteps`, `ployz_store::build::github_report`).
    Reporting(RunEnd),
    /// The report handler's own `githubFinish(build, "ended")` (`store-github-builds.server.ts::recordStoreGithubBuildSteps`).
    Finishing(Finish),
    /// The report handler's `sendInngestEvent` (`store-github-builds.server.ts::recordStoreGithubBuildSteps`).
    Waking,
    /// The job has exited, or GitHub ended it.
    Exited,
}

impl Job {
    /// Between requests: GitHub ending the run ends the job here. Inside a request, Cloud web
    /// goes on serving it.
    fn between_requests(self) -> bool {
        match self {
            Self::Queued | Self::Building | Self::Pushed => true,
            Self::CheckingIn(_)
            | Self::Reporting(_)
            | Self::Finishing(_)
            | Self::Waking
            | Self::Exited => false,
        }
    }
}

/// A second check-in request of the same run, under the two-request lift.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Again {
    /// The model runs one request.
    Absent,
    /// Not sent yet.
    Unsent,
    CheckingIn(CheckIn),
    /// It returned.
    Returned,
}

/// Where the user's cancel is.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum User {
    /// The Store's `cancel` is next: one write that turns the Deployment Cancelled and ends
    /// its GitHub builds (`ployz_store::deployment::lifecycle::cancel`,
    /// `ployz_store::build::end_github_builds`).
    Idle,
    /// Under `stop_later`: the later `github_stop` write is next.
    Stopping,
    /// `afterWrite`'s `cancelDeploymentOwedRuns` cancels the run that write owed
    /// (`config-store.server.ts::afterWrite`, `store-github-builds.server.ts::cancelDeploymentOwedRuns`).
    Cancelling,
    Done,
}

/// Where the Deployment runner's report on the build is. The runner's `run-deployment` step
/// runs after every walk returned (`store-deployment.inngest.ts::createRunStoreDeployment`),
/// so its first Building report lands once the walk is `Done`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Servers {
    /// Its report is next, while the build is pending or building.
    Idle,
    /// It reported, or `record` refused it: the runner stopped, and the Deployment lapses
    /// Unknown.
    Done,
}

/// Who stopped the builds: the walk at `store-github-builds.server.ts::checkStoreGithubBuild`, or a user's cancel.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Stopper {
    Walk,
    User,
}

/// Who cancelled the run on GitHub.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Canceller {
    /// Past the budget (`store-github-builds.server.ts::checkStoreGithubBuild`).
    Budget,
    /// After the start limit's finish (`store-github-builds.server.ts::checkStoreGithubBuild`).
    StartLimit,
    /// `store-github-builds.server.ts::cancelStoreGithubBuilds`.
    Stop(Stopper),
}

/// Who ran a `github_finish`: the walk, or the report handler (`store-github-builds.server.ts::recordStoreGithubBuildSteps`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Finisher {
    Walk,
    Report,
}

/// What one `github_finish` statement did.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum FinishStep {
    /// The re-read found the build passed on, and it returned `Ended(Pending)` (`ployz_client::sdk::github_build::github_finish`).
    PassedOn,
    /// The re-read found the build no longer building, and it returned it (`ployz_client::sdk::github_build::github_finish`).
    NotBuilding(Status),
    /// The re-read found it building; `grant` is whether it found the grant.
    Reread { grant: bool },
    /// `inspect_grant` read this.
    Inspected(GrantRead),
    /// `inspect_grant` read nothing pushed for a grant that received the push, because its
    /// Machine lost the grant, and the re-read found a Built report: Pushed(None)
    /// (`ployzd_core::management::build_grant::BuildGrants::inspect`,
    /// `ployz_client::sdk::github_build::grant_read`).
    LostPush,
    /// An unreachable Machine at an Ended look: Waiting (`ployz_client::sdk::github_build::github_finish`).
    WaitsForMachine,
    /// `github_end` accepted this end.
    Settled(End),
    /// `github_end` refused this end.
    Refused(End),
}

/// The branch a step took, for the `COVERAGE` rows and the story.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Branch {
    Open {
        open: bool,
    },
    WaitEnded {
        until: Until,
        woken: bool,
    },
    /// The start window ran out.
    WindowRanOut,
    /// `heldGithubBuild` at `store-github-builds.server.ts::checkStoreGithubBuild`. `held` is false when it returns done; `rerun` is a step
    /// that already ran before.
    Looked {
        held: bool,
        grant: bool,
        rerun: bool,
    },
    DeploymentCancelled,
    PastBudget,
    ReportedEnded,
    /// The Deployment is queued and nothing ended the look yet.
    StillQueued {
        grant: bool,
    },
    Asked {
        grant: bool,
        ended: bool,
        github_unreachable: bool,
        start_limit: bool,
        woken: bool,
    },
    Cancelled(Canceller),
    Finish {
        by: Finisher,
        look: GithubLook,
        step: FinishStep,
    },
    /// The step failed, by a crash or a refused settle; `retried`: Inngest runs it again.
    StepFailed {
        crash: bool,
        retried: bool,
    },
    /// The walk's `github_stop`: `found` when a run held the build, which it failed
    /// "cancelled", owing the run its cancel.
    Stopped {
        by: Stopper,
        found: bool,
    },
    /// Under `stop_later`: the Deployment leaves flight, its builds untouched.
    LeftFlight,
    PreCheck {
        request: Request,
        pass: bool,
    },
    Minted {
        request: Request,
        mint: Mint,
    },
    CheckInEnded {
        request: Request,
        why: Why,
        ok: bool,
    },
    CheckedIn {
        request: Request,
        ok: bool,
    },
    Pushed,
    GrantLost,
    Reported {
        end: RunEnd,
        ok: bool,
    },
    Quit,
    /// The report's end event: `dropped` when an earlier sender already sent the run's one wake.
    Woke {
        waiting: bool,
        dropped: bool,
    },
    /// A user's cancel: `found` when a run held the build, which the same write failed
    /// "cancelled", owing the run its cancel.
    UserCancelled {
        found: bool,
    },
    RunCompleted {
        killed: bool,
    },
    /// The Deployment runner's Building report: `record` took it, or refused it.
    ServersReported {
        ok: bool,
    },
    /// The retried record's read of the build after its refused write: `follows` when the run
    /// holds it.
    StartRead {
        follows: bool,
    },
    /// The retried record's write.
    HandOff(Recorded),
    /// The first try's timed-out hand-off.
    DelayedHandOff(Recorded),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is a separate fact the properties and rows read"
)]
struct State {
    deployment: Deployment,
    row: Row,
    /// The grant's Machine received the push.
    pushed: bool,
    /// The grant's Machine no longer holds the grant: it expired, or the daemon restarted
    /// (`ployzd_core::management::build_grant`, `ployzd_core::management::build_grant::BuildGrants::inspect`).
    lost: bool,
    /// Cloud asked GitHub to cancel the run.
    cancelled: bool,
    /// GitHub says the run completed.
    completed: bool,
    window_over: bool,
    /// The start limit's look has not run yet.
    limit_owed: bool,
    /// The run's one end event went out: the report, the webhook and a stop share its id.
    end_sent: bool,
    walk: Walk,
    job: Job,
    again: Again,
    user: User,
    /// How many crashes the model has spent.
    crashes: u8,
    /// The start limit ended a run whose check-in committed, or cancelled one while it held the
    /// build with its check-in committed.
    limit_took: bool,
    /// The start limit's Unstarted was refused because the run had checked in.
    limit_waited: bool,
    /// A check-in committed for a Deployment the user cancelled.
    granted_after_cancel: bool,
    /// A check-in committed over a grant already recorded.
    grant_replaced: bool,
    recorded: Commit,
    swapped: bool,
    key_after_cancel: bool,
    /// The walk's start was a retry, whose first try's `githubDispatched` timed out, so its
    /// record runs in a step of its own (`store-deployment.inngest.ts::startGithubBuilds`).
    retried: bool,
    /// The first try's timed-out `githubDispatched` has not committed or been refused yet.
    delayed: bool,
    servers: Servers,
    /// A Server's report landed on a build a GitHub run held.
    server_on_github: bool,
    /// `record` refused a Server's report: the runner stopped.
    servers_refused: bool,
    took: Option<Branch>,
}

impl State {
    /// `github_end` in core/crates/ployz-store/src/build/github.rs, for run `run`; its guard is
    /// `github_end_holds` in `ployz-decide`.
    fn github_end(&mut self, broken: Broken, run: Run, end: End) -> Result<Status, ()> {
        // Without the grant guard the Store treats an Unstarted end like any other.
        let kind = match end {
            End::Unstarted(_) if broken.unstarted_ignores_grant => EndKind::Failed,
            End::Unstarted(_) => EndKind::Unstarted,
            End::Built => EndKind::Built,
            End::Failed(_) => EndKind::Failed,
            End::Skipped(_) => EndKind::Skipped,
        };
        if !github_end_holds(
            kind,
            Target::Run {
                building_on: self.row.hold(run),
            },
        ) {
            return Err(());
        }
        let status = match end {
            End::Built => Status::Built,
            End::Failed(_) => Status::Failed,
            End::Skipped(_) | End::Unstarted(_) => {
                self.row.github = None;
                self.row.skipped = true;
                Status::Pending
            }
        };
        self.row.status = status;
        Ok(status)
    }

    /// The run's one end event (`sendEventAtMostOnce`): it reaches the walk only while it waits
    /// (`step.waitForEvent`), and a wait whose window ended has already timed out.
    fn wake(&mut self) -> bool {
        if self.end_sent {
            return false;
        }
        self.end_sent = true;
        if let Walk::Waiting {
            check,
            until,
            woken: false,
        } = self.walk
            && !(until == Until::WindowEnd && self.window_over)
        {
            self.walk = Walk::Waiting {
                check,
                until,
                woken: true,
            };
            return true;
        }
        false
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag removes one independent guard"
)]
struct Broken {
    /// `github_end` accepts Unstarted from a run that checked in: the grant guard
    /// (`ployz_store::build::github_end`) is gone.
    unstarted_ignores_grant: bool,
    /// `github_check_in` commits for a Deployment no longer in flight, and over a grant: its
    /// guard (`ployz_store::build::github_check_in`) is gone.
    check_in_unguarded: bool,
    /// The start limit cancels the run whatever its finish answered: the `"waiting"` return
    /// and the `ended.owed` gate before `cancelOwed`
    /// (`store-github-builds.server.ts::checkStoreGithubBuild::finish`) are gone, as before
    /// the Store decided each cancel.
    cancel_ignores_done: bool,
    /// The start limit settles by the grant, as `github_finish(timed_out=true)` did before
    /// the code passed its look: the finding.
    start_limit_reads_the_grant: bool,
    /// `record` takes a Server's report on a build a GitHub run holds: its guard is gone.
    record_ignores_github: bool,
    /// The retried record step answers `done` when its write of the run is not taken:
    /// `github_dispatched` refuses the run that already holds the build, and
    /// `recordStoreGithubBuild` returns without `heldRun`'s read: the walk returns while that
    /// run holds it.
    start_leaves_held_run: bool,
    retry_reads_head: bool,
    key_before_commit: bool,
}

/// One `sometimes`: a branch the code handles, read from the state that took it.
type Coverage = harness::Coverage<BuildHandoff>;

fn finished(state: &State, by: Finisher, look: GithubLook, step: FinishStep) -> bool {
    took(state.took, Branch::Finish { by, look, step })
}

fn walk_settled(state: &State, look: GithubLook, end: End) -> bool {
    finished(state, Finisher::Walk, look, FinishStep::Settled(end))
}

fn settled_by(state: &State, by: Finisher, look: GithubLook) -> bool {
    matches!(
        state.took,
        Some(Branch::Finish { by: b, look: l, step: FinishStep::Settled(_) }) if b == by && l == look
    )
}

/// A `look`'s inspect read nothing pushed for a run that pushed and reported Built, because
/// its grant's Machine lost the grant, and its settle of Skipped `why` is next.
fn lost_after_built(state: &State, look: GithubLook, why: Why) -> bool {
    let Some(Branch::Finish {
        by,
        look: read_by,
        step: FinishStep::LostPush,
    }) = state.took
    else {
        return false;
    };
    let next = match by {
        Finisher::Walk => match state.walk {
            Walk::Checking {
                at: At::Finishing { at, .. },
                ..
            } => Some(at),
            Walk::Start(_)
            | Walk::Open(_)
            | Walk::Waiting { .. }
            | Walk::Checking { .. }
            | Walk::Done
            | Walk::GaveUp => None,
        },
        Finisher::Report => match state.job {
            Job::Finishing(at) => Some(at),
            Job::Queued
            | Job::CheckingIn(_)
            | Job::Building
            | Job::Pushed
            | Job::Reporting(_)
            | Job::Waking
            | Job::Exited => None,
        },
    };
    read_by == look && next == Some(Finish::Settle(End::Skipped(why)))
}

/// Each branch the bounds reach, on the code and with `start_limit_reads_the_grant`, or only
/// with it. `the_code_keeps_a_started_run` expects every `Both` row, and
/// `timed_out_breaks_only_the_finding` every row.
const COVERAGE: &[Coverage] = &[
    // The walk's steps (`store-deployment.inngest.ts::walkGithub`).
    Coverage {
        name: "github-open finds the build on GitHub and the walk waits",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::Open { open: true }),
    },
    Coverage {
        name: "github-open finds the build no longer on GitHub and the walk ends",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::Open { open: false }),
    },
    Coverage {
        name: "github-wait ends with the run's event",
        on: everywhere,
        omit: None,
        reached: |_, state| matches!(state.took, Some(Branch::WaitEnded { woken: true, .. })),
    },
    Coverage {
        name: "github-wait times out",
        on: everywhere,
        omit: None,
        reached: |_, state| matches!(state.took, Some(Branch::WaitEnded { woken: false, .. })),
    },
    Coverage {
        name: "the start window runs out while the walk isn't waiting, so its next wait is Inngest's least",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::WaitEnded {
                    until: Until::Now,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "the run's end lands after the start window ran out, on a wait that already timed out",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.window_over
                && matches!(
                    state.took,
                    Some(Branch::Woke {
                        waiting: false,
                        dropped: false
                    })
                )
                && matches!(
                    state.walk,
                    Walk::Waiting {
                        until: Until::WindowEnd,
                        ..
                    }
                )
        },
    },
    // checkStoreGithubBuild.
    Coverage {
        name: "checkStoreGithubBuild's read finds the build no longer building and returns done",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Looked {
                    held: false,
                    rerun: false,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "checkStoreGithubBuild's read finds a run with no grant",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Looked {
                    held: true,
                    grant: false,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "checkStoreGithubBuild's read finds a run that checked in",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Looked {
                    held: true,
                    grant: true,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "the walk finds the Deployment cancelled and stops its GitHub builds",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::DeploymentCancelled),
    },
    Coverage {
        name: "the walk finds a run past its budget",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::PastBudget),
    },
    Coverage {
        name: "a wake GitHub doesn't confirm, inside the start window, leaves a run with no grant waiting",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Asked {
                    grant: false,
                    ended: false,
                    start_limit: false,
                    woken: true,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "after a wake that proved nothing, the start limit is a later look, once the window ran out",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Asked {
                    grant: false,
                    ended: false,
                    start_limit: true,
                    ..
                })
            ) && matches!(state.walk, Walk::Checking { check: 1.., .. })
        },
    },
    Coverage {
        name: "a run whose end's wake was lost is found ended when the next wait times out",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Asked {
                    ended: true,
                    woken: false,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "the final report came, so a run that checked in gets finish(\"ended\")",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::ReportedEnded),
    },
    Coverage {
        name: "runEnded says a run with no grant completed, and it gets finish(\"ended\")",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Asked {
                    grant: false,
                    ended: true,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "the start limit calls finish(\"start_limit\") for a run its read found with no grant",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Asked {
                    grant: false,
                    ended: false,
                    start_limit: true,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "runEnded says a run that checked in completed, and it gets finish(\"ended\")",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Asked {
                    grant: true,
                    ended: true,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "the walk waits for a run that checked in and is still running",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Asked {
                    grant: true,
                    ended: false,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "runEnded reads GitHub unreachable as a run still running",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Asked {
                    github_unreachable: true,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "the budget's settle owes the run its cancel, and Cloud cancels it",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::Cancelled(Canceller::Budget)),
    },
    Coverage {
        name: "the start limit's settle owes the run its cancel, and Cloud cancels it",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::Cancelled(Canceller::StartLimit)),
    },
    Coverage {
        name: "the walk's cancelStoreGithubBuilds cancels the run",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::Cancelled(Canceller::Stop(Stopper::Walk)),
            )
        },
    },
    Coverage {
        name: "the user's cancelStoreGithubBuilds cancels the run",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::Cancelled(Canceller::Stop(Stopper::User)),
            )
        },
    },
    // github_finish (`ployz_client::sdk::github_build::github_finish`).
    Coverage {
        name: "github_finish's re-read finds the build passed on",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Finish {
                    step: FinishStep::PassedOn,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "github_finish's re-read finds the build built or failed",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Finish {
                    step: FinishStep::NotBuilding(Status::Built | Status::Failed),
                    ..
                })
            )
        },
    },
    Coverage {
        name: "github_finish's re-read finds the grant the start limit's read did not",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            finished(
                state,
                Finisher::Walk,
                GithubLook::StartLimit,
                FinishStep::Reread { grant: true },
            )
        },
    },
    Coverage {
        name: "the start limit passes on a run that never checked in, Unstarted \"no runner started the build in time\"",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            walk_settled(
                state,
                GithubLook::StartLimit,
                End::Unstarted(Why::NoRunnerInTime),
            )
        },
    },
    Coverage {
        name: "an Ended look passes on a run that never checked in, Unstarted \"the run ended before it started the build\"",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            walk_settled(
                state,
                GithubLook::Ended,
                End::Unstarted(Why::EndedBeforeStart),
            )
        },
    },
    Coverage {
        name: "the start limit's Unstarted is refused because the run checked in, and github_finish answers Waiting",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            finished(
                state,
                Finisher::Walk,
                GithubLook::StartLimit,
                FinishStep::Refused(End::Unstarted(Why::NoRunnerInTime)),
            ) && state.limit_waited
        },
    },
    Coverage {
        name: "the start limit settles a run that checked in Skipped \"the run ran out of time\"",
        on: |model| model.broken.start_limit_reads_the_grant,
        omit: None,
        reached: |_, state| {
            walk_settled(
                state,
                GithubLook::StartLimit,
                End::Skipped(Why::RanOutOfTime),
            )
        },
    },
    Coverage {
        name: "the start limit fails a run that checked in, its grant's Machine unreachable",
        on: |model| model.broken.start_limit_reads_the_grant,
        omit: None,
        reached: |_, state| {
            walk_settled(state, GithubLook::StartLimit, End::Failed(Why::Unreachable))
        },
    },
    Coverage {
        name: "github_finish settles Built from a pushed grant and a Built report",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Finish {
                    step: FinishStep::Settled(End::Built),
                    ..
                })
            )
        },
    },
    Coverage {
        name: "github_finish settles Failed \"a build step failed\"",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Finish {
                    step: FinishStep::Settled(End::Failed(Why::StepFailed)),
                    ..
                })
            )
        },
    },
    Coverage {
        name: "an Ended look settles Skipped \"the run ended without pushing an image\"",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Finish {
                    look: GithubLook::Ended,
                    step: FinishStep::Settled(End::Skipped(Why::EndedWithoutPushing)),
                    ..
                })
            )
        },
    },
    Coverage {
        name: "the budget settles Skipped \"the run ran out of time\"",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            walk_settled(state, GithubLook::Budget, End::Skipped(Why::RanOutOfTime))
        },
    },
    Coverage {
        name: "the budget fails the build, its grant's Machine unreachable",
        on: everywhere,
        omit: None,
        reached: |_, state| walk_settled(state, GithubLook::Budget, End::Failed(Why::Unreachable)),
    },
    Coverage {
        name: "an Ended look waits for an unreachable grant Machine",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Finish {
                    look: GithubLook::Ended,
                    step: FinishStep::WaitsForMachine,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "github_finish fails the build on the Machine's refusal",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Finish {
                    step: FinishStep::Settled(End::Failed(Why::Refused)),
                    ..
                })
            )
        },
    },
    Coverage {
        name: "after the start limit waited for a run that checked in, an Ended look settles it",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.limit_waited && settled_by(state, Finisher::Walk, GithubLook::Ended)
        },
    },
    Coverage {
        name: "after the start limit waited for a run that checked in, the budget settles it",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.limit_waited && settled_by(state, Finisher::Walk, GithubLook::Budget)
        },
    },
    Coverage {
        name: "after the start limit waited for a run that checked in, the report's own github_finish settles it",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.limit_waited && settled_by(state, Finisher::Report, GithubLook::Ended)
        },
    },
    // Inngest's at-least-once steps (`store-deployment.inngest.ts::createRunStoreDeployment`).
    Coverage {
        name: "a github-check step dies after an effect landed, and Inngest runs it again",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::StepFailed {
                    crash: true,
                    retried: true,
                },
            )
        },
    },
    Coverage {
        name: "a github-check step's refused settle fails it, and Inngest runs it again",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::StepFailed {
                    crash: false,
                    retried: true,
                },
            )
        },
    },
    Coverage {
        name: "a re-run of a github-check step finds the build no longer building",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::Looked {
                    held: false,
                    rerun: true,
                    ..
                })
            )
        },
    },
    // cancelStoreGithubBuilds (`store-github-builds.server.ts::cancelStoreGithubBuilds`).
    Coverage {
        name: "the walk's github_stop finds no run holding the build: a user's cancel already ended it",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::Stopped {
                    by: Stopper::Walk,
                    found: false,
                },
            )
        },
    },
    Coverage {
        name: "a user's cancel fails the build \"cancelled\" in its own write, owing its run a cancel",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::UserCancelled { found: true }),
    },
    Coverage {
        name: "a user's cancel finds no run holding the build",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::UserCancelled { found: false }),
    },
    // The runner (`ployz_client::sdk::github_build::github_check_in`, `ployz_client::sdk::github_build::github_report`).
    Coverage {
        name: "the check-in's pre-check passes",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::PreCheck {
                    request: Request::Job,
                    pass: true,
                },
            )
        },
    },
    Coverage {
        name: "the check-in's pre-check refuses a build no longer on GitHub",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::PreCheck {
                    request: Request::Job,
                    pass: false,
                },
            )
        },
    },
    Coverage {
        name: "the Machine mints a grant",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::Minted {
                    request: Request::Job,
                    mint: Mint::Minted,
                },
            )
        },
    },
    Coverage {
        name: "a leaving Machine refuses the mint, and it moves on to another Server",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::Minted {
                    request: Request::Job,
                    mint: Mint::Departing,
                },
            )
        },
    },
    Coverage {
        name: "the mint fails, and the check-in fails",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::Minted {
                    request: Request::Job,
                    mint: Mint::Fails,
                },
            )
        },
    },
    Coverage {
        name: "the old-mint skip passes the build on Unstarted",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::CheckInEnded {
                    request: Request::Job,
                    why: Why::OldMint,
                    ok: true,
                },
            )
        },
    },
    Coverage {
        name: "the old-mint skip's Unstarted is refused",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::CheckInEnded {
                    request: Request::Job,
                    why: Why::OldMint,
                    ok: false,
                },
            )
        },
    },
    Coverage {
        name: "an enforcing Machine's refusal passes the build on Unstarted",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::CheckInEnded {
                    request: Request::Job,
                    why: Why::Refused,
                    ok: true,
                },
            )
        },
    },
    Coverage {
        name: "an enforcing Machine's refusal's Unstarted is refused, and ignored",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::CheckInEnded {
                    request: Request::Job,
                    why: Why::Refused,
                    ok: false,
                },
            )
        },
    },
    Coverage {
        name: "the Store's github_check_in commits the grant",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::CheckedIn {
                    request: Request::Job,
                    ok: true,
                },
            )
        },
    },
    Coverage {
        name: "the Store's github_check_in refuses, leaving the minted grant unrecorded",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::CheckedIn {
                    request: Request::Job,
                    ok: false,
                },
            )
        },
    },
    Coverage {
        name: "the runner pushes into the grant's Machine",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::Pushed),
    },
    Coverage {
        name: "the final report says Built",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::Reported {
                    end: RunEnd::Built,
                    ok: true,
                },
            )
        },
    },
    Coverage {
        name: "the final report says Failed",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::Reported {
                    end: RunEnd::Failed,
                    ok: true,
                },
            )
        },
    },
    Coverage {
        name: "the final report is refused",
        on: everywhere,
        omit: None,
        reached: |_, state| matches!(state.took, Some(Branch::Reported { ok: false, .. })),
    },
    Coverage {
        name: "the job stops before its final report",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::Quit),
    },
    Coverage {
        name: "the report's event wakes the waiting walk",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::Woke {
                    waiting: true,
                    dropped: false,
                },
            )
        },
    },
    Coverage {
        name: "the report's event finds no wait",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(
                state.took,
                Branch::Woke {
                    waiting: false,
                    dropped: false,
                },
            )
        },
    },
    Coverage {
        name: "the report's end event is dropped: GitHub's workflow_run already sent the run's one wake",
        on: everywhere,
        omit: None,
        reached: |_, state| matches!(state.took, Some(Branch::Woke { dropped: true, .. })),
    },
    // The grant's Machine.
    Coverage {
        name: "after the grant's Machine lost a grant that received the push, an Ended look reads nothing pushed for a Built report, and its Skipped \"the run ended without pushing an image\" settle is next",
        on: everywhere,
        omit: None,
        reached: |_, state| lost_after_built(state, GithubLook::Ended, Why::EndedWithoutPushing),
    },
    Coverage {
        name: "after the grant's Machine lost a grant that received the push, the budget reads nothing pushed for a Built report, and its Skipped \"the run ran out of time\" settle is next",
        on: everywhere,
        omit: None,
        reached: |_, state| lost_after_built(state, GithubLook::Budget, Why::RanOutOfTime),
    },
    // The Deployment runner.
    Coverage {
        name: "the Servers take a build GitHub passed on",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::ServersReported { ok: true }) && !state.server_on_github
        },
    },
    // The retried start.
    Coverage {
        name: "the first try's hand-off commits first: the retry's write of the same run finds it holding the build, and the walk follows it",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::HandOff(Recorded::Held)),
    },
    Coverage {
        name: "the retry's write is refused and owes the run its cancel: its second read finds no run holding the build, and the walk returns",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::StartRead { follows: false }),
    },
    Coverage {
        name: "the retry's write commits, and the walk follows the run",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::HandOff(Recorded::Wrote)),
    },
    Coverage {
        name: "the first try's late hand-off finds the retry's write of the same run holding the build, and changes nothing",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::DelayedHandOff(Recorded::Held)),
    },
    Coverage {
        name: "the first try's late hand-off is refused, since the build is no longer waiting",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::DelayedHandOff(Recorded::Refused)),
    },
    Coverage {
        name: "after a retried record, a look passes on the run, and the Servers take the build",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.retried
                && !state.limit_waited
                && took(state.took, Branch::ServersReported { ok: true })
        },
    },
    Coverage {
        name: "after a retried record, the run checked in: the start limit waits for it, and a later look settles it",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.retried
                && state.limit_waited
                && [GithubLook::Ended, GithubLook::Budget]
                    .into_iter()
                    .any(|look| settled_by(state, Finisher::Walk, look))
        },
    },
    // GitHub.
    Coverage {
        name: "GitHub ends a cancelled run and its job",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::RunCompleted { killed: true }),
    },
    Coverage {
        name: "GitHub completes a run whose job exited",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::RunCompleted { killed: false }),
    },
];

/// Who steps.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Who {
    Walk,
    Job,
    /// The second check-in request, under the two-request lift.
    Again,
    User,
    Github,
    /// The grant's Machine.
    Machine,
    /// The Deployment runner, which builds on the Servers.
    Servers,
    /// The first try's timed-out `githubDispatched`, still running in the native SDK.
    Delayed,
    /// The start window's end, `START_WITHIN_MINUTES` after the first `github-open`.
    Clock,
}

/// Which way a step goes, where the code or the world decides.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Pick {
    Go,
    /// The clock is past the budget (`store-github-builds.server.ts::checkStoreGithubBuild`).
    PastBudget,
    /// GitHub can't be reached, which `runEnded` reads as running (`store-github-builds.server.ts`).
    GithubDown,
    Grant(GrantRead),
    Mint(Mint),
    Push,
    ReportBuilt,
    ReportFailed,
    Quit,
    /// The step's process dies here, or a Store call times out after its work committed
    /// (`ployz_client::sdk::store_call::bounded`), and Inngest runs the step again.
    Crash,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Action {
    who: Who,
    pick: Pick,
}

#[derive(Clone, Copy, Debug)]
struct BuildHandoff {
    /// How many check-in requests the run sends: 1, or 2 under the lift.
    requests: u8,
    /// How many times a step may crash.
    crashes: u8,
    broken: Broken,
    /// The Deployment leaves flight in one write and its builds stop in a later one, as the
    /// walk's `github-failed` step (`failStoreDeploymentUnrun`) and then its `github-stop`
    /// step (`cancelStoreGithubBuilds`) do, and `onFailure`'s `stopRun`
    /// (`store-deployment.inngest.ts::createRunStoreDeployment`). The user's step stands for
    /// that exit; without it, the user's cancel ends the builds in its own write.
    stop_later: bool,
}

/// Where one `github_finish` statement leads.
enum Next {
    At(Finish),
    Returned(Finished),
}

impl BuildHandoff {
    /// One `github_finish` statement under `look`, by `by`.
    fn finish(
        &self,
        state: &mut State,
        by: Finisher,
        look: GithubLook,
        at: Finish,
        pick: Pick,
    ) -> Next {
        // Under the finding, the start limit passes the look the code passed before it had one.
        let called = if look == GithubLook::StartLimit && self.broken.start_limit_reads_the_grant {
            GithubLook::Budget
        } else {
            look
        };
        let step = |step| Some(Branch::Finish { by, look, step });
        match at {
            Finish::Read => {
                // `ployz_client::sdk::github_build::github_finish`: `github_build` reads the hand-off.
                let Some(github) = state.row.github else {
                    state.took = step(FinishStep::PassedOn);
                    return Next::Returned(Finished::Ended {
                        status: Status::Pending,
                        owed: false,
                    });
                };
                if state.row.status != Status::Building {
                    state.took = step(FinishStep::NotBuilding(state.row.status));
                    return Next::Returned(Finished::Ended {
                        status: state.row.status,
                        owed: false,
                    });
                }
                state.took = step(FinishStep::Reread {
                    grant: github.grant.is_some(),
                });
                // core/crates/ployz-client/src/sdk/github_build.rs: `github_finish` asks `first`.
                Next::At(
                    match real::first(
                        github
                            .grant
                            .as_ref()
                            .map_or(real::Taken::NotCheckedIn, real::Taken::Granted),
                        called,
                    ) {
                        First::Unstarted(why) => Finish::Settle(End::Unstarted(Why::of(&why))),
                        First::Unbuilt(why) => Finish::Settle(End::Failed(Why::of(&why))),
                        First::ReadGrant(_) => Finish::Inspect {
                            ended: github.ended,
                        },
                    },
                )
            }
            Finish::Inspect { ended } => {
                let Pick::Grant(read) = pick else {
                    unreachable!("an inspect is offered only grant reads")
                };
                // What the Machine answers for the push (`ployz_client::sdk::github_build::github_finish`).
                let read_push = state.pushed && !state.lost;
                state.took = step(
                    if read == GrantRead::Pushed
                        && state.pushed
                        && !read_push
                        && ended == Some(RunEnd::Built)
                    {
                        FinishStep::LostPush
                    } else {
                        FinishStep::Inspected(read)
                    },
                );
                // `inspect_grant`'s answer, as `github_finish` hands it to `after_read`.
                let answer = match read {
                    GrantRead::Pushed => real::GrantRead::Pushed(read_push.then(digest)),
                    GrantRead::Refused => real::GrantRead::Refused(Why::Refused.message()),
                    GrantRead::Unreachable => real::GrantRead::Unreachable,
                };
                let ended = ended.map(|ended| match ended {
                    RunEnd::Built => EndedRun::Built(()),
                    RunEnd::Failed => EndedRun::Failed,
                });
                match real::after_read(ended, called, answer) {
                    None => {
                        state.took = step(FinishStep::WaitsForMachine);
                        Next::Returned(Finished::Waiting)
                    }
                    Some(ending) => Next::At(Finish::Settle(match ending {
                        real::Ending::Built { .. } => End::Built,
                        real::Ending::Failed(why) => End::Failed(Why::of(&why)),
                        real::Ending::Skipped(why) => End::Skipped(Why::of(&why)),
                    })),
                }
            }
            Finish::Settle(end) => {
                // `ployz_client::sdk::github_build::github_finish` takes the run from the re-read; the model has one.
                let started = state.row.started_on(RUN);
                let limit = by == Finisher::Walk && look == GithubLook::StartLimit;
                match state.github_end(self.broken, RUN, end) {
                    Ok(status) => {
                        state.took = step(FinishStep::Settled(end));
                        if limit && started {
                            state.limit_took = true;
                        }
                        // `github_settle` owes a dispatched run its cancel for the budget
                        // and the start limit (`owe` in `github_finish`).
                        Next::Returned(Finished::Ended {
                            status,
                            owed: look != GithubLook::Ended,
                        })
                    }
                    Err(()) => {
                        state.took = step(FinishStep::Refused(end));
                        match end {
                            // `ployz_client::sdk::github_build::github_finish`.
                            End::Unstarted(_) => {
                                if limit && started {
                                    state.limit_waited = true;
                                }
                                Next::Returned(Finished::Waiting)
                            }
                            End::Built | End::Failed(_) | End::Skipped(_) => {
                                Next::Returned(Finished::Conflict)
                            }
                        }
                    }
                }
            }
        }
    }

    /// `end_github_builds` in the write of `github_stop` or of a user's cancel
    /// (`ployz_store::build::end_github_builds`): a build a run holds fails "cancelled", and
    /// the run is owed its cancel. Returns whether a run held it.
    fn end_github_builds(state: &mut State) -> bool {
        let found = state.row.building_on(RUN).is_some();
        if found {
            state
                .github_end(Broken::default(), RUN, End::Failed(Why::Cancelled))
                .expect("a build its run holds takes Failed from that run");
        }
        found
    }

    /// The retried record step's steps (`store-github-builds.server.ts::recordStoreGithubBuild`).
    fn start(&self, state: &mut State, at: Start) {
        state.walk = match at {
            Start::HandOff => {
                let commit = if self.broken.retry_reads_head {
                    Commit::Moved
                } else {
                    Commit::Frozen
                };
                state.swapped |= commit != Commit::Frozen;
                let recorded = Self::hand_off(state, commit, self.broken.start_leaves_held_run);
                state.took = Some(Branch::HandOff(recorded));
                match recorded {
                    Recorded::Wrote | Recorded::Held => Walk::Open(0),
                    // `recordRun` cancels the run the refusal owed.
                    Recorded::Refused => {
                        state.cancelled = true;
                        if self.broken.start_leaves_held_run {
                            Walk::Done
                        } else {
                            Walk::Start(Start::Reread)
                        }
                    }
                }
            }
            Start::Reread => {
                // `heldRun`: the run holds the build while it is building on GitHub.
                let follows = state.row.status == Status::Building && state.row.github.is_some();
                state.took = Some(Branch::StartRead { follows });
                if follows { Walk::Open(0) } else { Walk::Done }
            }
        };
    }

    /// `ployz_store::build::github_dispatched` for `RUN`: Held when `RUN` already holds the
    /// build (unless `refuses_held`, the broken record), committed only for a waiting build
    /// of a Deployment in flight, else refused.
    fn hand_off(state: &mut State, commit: Commit, refuses_held: bool) -> Recorded {
        if !refuses_held && state.row.building_on(RUN).is_some() {
            return Recorded::Held;
        }
        let waiting = state.deployment == Deployment::Queued
            && state.row.status == Status::Pending
            && state.row.github.is_none()
            && !state.row.skipped;
        if !waiting {
            return Recorded::Refused;
        }
        state.recorded = commit;
        state.row.status = Status::Building;
        state.row.github = Some(Github {
            run: RUN,
            grant: None,
            ended: None,
        });
        Recorded::Wrote
    }

    fn walk(&self, state: &mut State, pick: Pick) {
        match state.walk {
            Walk::Start(at) => self.start(state, at),
            Walk::Open(check) => {
                // `storeGithubBuildOpen`.
                let open = state.row.github.is_some() && state.row.status == Status::Building;
                state.took = Some(Branch::Open { open });
                let until = if !state.limit_owed {
                    Until::Interval
                } else if state.window_over {
                    Until::Now
                } else {
                    Until::WindowEnd
                };
                state.walk = if open {
                    Walk::Waiting {
                        check,
                        until,
                        woken: false,
                    }
                } else {
                    Walk::Done
                };
            }
            Walk::Waiting {
                check,
                until,
                woken,
            } => {
                if !woken && until == Until::WindowEnd {
                    state.window_over = true;
                }
                let start_limit = state.limit_owed && !(until == Until::WindowEnd && woken);
                state.limit_owed &= !start_limit;
                state.took = Some(Branch::WaitEnded { until, woken });
                state.walk = Walk::Checking {
                    check,
                    seen: Seen { woken, start_limit },
                    attempt: 0,
                    at: At::Read,
                };
            }
            Walk::Checking {
                check,
                seen,
                attempt,
                at,
            } => {
                if pick == Pick::Crash {
                    state.crashes += 1;
                    Self::fail_step(state, check, seen, attempt, true);
                    return;
                }
                let next = self.check(state, check, seen, attempt, at, pick);
                if let Some(at) = next {
                    state.walk = Walk::Checking {
                        check,
                        seen,
                        attempt,
                        at,
                    };
                }
            }
            Walk::Done | Walk::GaveUp => unreachable!("a walk that ended takes no step"),
        }
    }

    fn fail_step(state: &mut State, check: u8, seen: Seen, attempt: u8, crash: bool) {
        let retried = attempt < RETRIES;
        state.took = Some(Branch::StepFailed { crash, retried });
        state.walk = if retried {
            Walk::Checking {
                check,
                seen,
                attempt: attempt + 1,
                at: At::Read,
            }
        } else {
            Walk::GaveUp
        };
    }

    /// One statement of `checkStoreGithubBuild`. Returns where the step is next, or None when
    /// it set the walk itself.
    fn check(
        &self,
        state: &mut State,
        check: u8,
        seen: Seen,
        attempt: u8,
        at: At,
        pick: Pick,
    ) -> Option<At> {
        let waits = |state: &mut State| state.walk = Walk::Open(check + 1);
        let finishing = |look| {
            Some(At::Finishing {
                look,
                at: Finish::Read,
            })
        };
        match at {
            At::Read => {
                // `store-github-builds.server.ts::checkStoreGithubBuild`.
                let held = state
                    .row
                    .github
                    .filter(|_| state.row.status == Status::Building);
                state.took = Some(Branch::Looked {
                    held: held.is_some(),
                    grant: held.is_some_and(|github| github.grant.is_some()),
                    rerun: attempt > 0,
                });
                let Some(github) = held else {
                    state.walk = Walk::Done;
                    return None;
                };
                Some(At::Deployment {
                    grant: github.grant.is_some(),
                    ended: github.ended.is_some(),
                })
            }
            At::Deployment {
                grant,
                ended: reported,
            } => {
                // `store-github-builds.server.ts::checkStoreGithubBuild`. An installation the Organization can use.
                if state.deployment == Deployment::Cancelled {
                    state.took = Some(Branch::DeploymentCancelled);
                    return Some(At::Stopping);
                }
                // `store-github-builds.server.ts::checkStoreGithubBuild`.
                if pick == Pick::PastBudget {
                    state.took = Some(Branch::PastBudget);
                    return finishing(GithubLook::Budget);
                }
                if grant && reported {
                    state.took = Some(Branch::ReportedEnded);
                    return finishing(GithubLook::Ended);
                }
                state.took = Some(Branch::StillQueued { grant });
                Some(At::AskingGithub { grant })
            }
            At::Stopping => {
                // `github_stop`: the Deployment, as committed, takes no more runs.
                let found = Self::end_github_builds(state);
                state.took = Some(Branch::Stopped {
                    by: Stopper::Walk,
                    found,
                });
                // `cancelOwed` cancels every run the Deployment still owes: this write's, or
                // the one a user's cancel owed and has not cancelled yet.
                if found || state.user == User::Cancelling {
                    Some(At::StopCancel)
                } else {
                    state.walk = Walk::Done;
                    None
                }
            }
            At::StopCancel => {
                state.cancelled = true;
                state.took = Some(Branch::Cancelled(Canceller::Stop(Stopper::Walk)));
                state.walk = Walk::Done;
                None
            }
            At::BudgetCancel => {
                state.cancelled = true;
                state.took = Some(Branch::Cancelled(Canceller::Budget));
                state.walk = Walk::Done;
                None
            }
            At::AskingGithub { grant } => {
                // `runEnded`.
                let github_unreachable = pick == Pick::GithubDown;
                let says_ended = state.completed && !github_unreachable;
                let start_limit = seen.start_limit;
                state.took = Some(Branch::Asked {
                    grant,
                    ended: says_ended,
                    github_unreachable,
                    start_limit,
                    woken: seen.woken,
                });
                if says_ended {
                    return finishing(GithubLook::Ended);
                }
                if grant || !start_limit {
                    waits(state);
                    return None;
                }
                finishing(GithubLook::StartLimit)
            }
            At::Finishing { look, at } => {
                match self.finish(state, Finisher::Walk, look, at, pick) {
                    Next::At(at) => Some(At::Finishing { look, at }),
                    Next::Returned(Finished::Conflict) => {
                        Self::fail_step(state, check, seen, attempt, false);
                        None
                    }
                    Next::Returned(found) => {
                        let waiting = found == Finished::Waiting;
                        let owed = matches!(found, Finished::Ended { owed: true, .. });
                        // `finish`: "waiting" returns, and Cloud cancels only what the
                        // settle owed.
                        match look {
                            GithubLook::StartLimit if owed || self.broken.cancel_ignores_done => {
                                return Some(At::LimitCancel { waiting });
                            }
                            GithubLook::Budget if owed => return Some(At::BudgetCancel),
                            GithubLook::StartLimit | GithubLook::Budget | GithubLook::Ended => {}
                        }
                        if waiting {
                            waits(state);
                        } else {
                            state.walk = Walk::Done;
                        }
                        None
                    }
                }
            }
            At::LimitCancel { waiting } => {
                // `store-github-builds.server.ts::checkStoreGithubBuild`.
                if state.row.started_on(RUN) {
                    state.limit_took = true;
                }
                state.cancelled = true;
                state.took = Some(Branch::Cancelled(Canceller::StartLimit));
                if waiting {
                    waits(state);
                } else {
                    state.walk = Walk::Done;
                }
                None
            }
        }
    }

    /// One statement of a check-in request after its pre-check. Returns its next one, or None
    /// once it returned; `Ok` is whether it checked in.
    fn check_in(
        &self,
        state: &mut State,
        request: Request,
        at: CheckIn,
        pick: Pick,
    ) -> Result<Option<CheckIn>, ()> {
        match at {
            CheckIn::Minting | CheckIn::MovingOn => {
                let Pick::Mint(mint) = pick else {
                    unreachable!("a mint is offered only its answers")
                };
                state.took = Some(Branch::Minted { request, mint });
                if mint == Mint::Minted && self.broken.key_before_commit {
                    state.key_after_cancel |= state.deployment == Deployment::Cancelled;
                }
                match mint {
                    Mint::Minted => Ok(Some(CheckIn::Committing)),
                    Mint::Old => Ok(Some(CheckIn::Unstarted(Why::OldMint))),
                    Mint::Enforced => Ok(Some(CheckIn::Unstarted(Why::Refused))),
                    Mint::Fails => Err(()),
                    Mint::Departing => Ok(Some(CheckIn::MovingOn)),
                }
            }
            CheckIn::Unstarted(why) => {
                // `ployz_client::sdk::github_build::github_check_in`: it ends the build Unstarted,
                // then returns an error whatever the end answered.
                let ok = state
                    .github_end(self.broken, RUN, End::Unstarted(why))
                    .is_ok();
                state.took = Some(Branch::CheckInEnded { request, why, ok });
                Err(())
            }
            CheckIn::Committing => {
                // `ployz_store::build::github_check_in`.
                let ok = match state.row.building_on(RUN) {
                    None => false,
                    Some(github) => {
                        let wanted = state.deployment == Deployment::Queued;
                        if !self.broken.check_in_unguarded
                            && !github_check_in_holds(state.row.hold(RUN), wanted)
                        {
                            false
                        } else {
                            state.granted_after_cancel |= !wanted;
                            state.grant_replaced |= github.grant.is_some();
                            state.key_after_cancel |= !wanted && !self.broken.key_before_commit;
                            state.swapped |= state.recorded != Commit::Frozen;
                            state.row.github = Some(Github {
                                grant: Some(request),
                                ..github
                            });
                            true
                        }
                    }
                };
                state.took = Some(Branch::CheckedIn { request, ok });
                if ok { Ok(None) } else { Err(()) }
            }
        }
    }

    /// The check-in's pre-check: Cloud web's `heldGithubBuild` (`store-github-builds.server.ts::checkInStoreGithubBuild`), then
    /// `github_authorize` and the SDK's check (`ployz_client::sdk::github_build::github_check_in`).
    fn pre_check(state: &mut State, request: Request) -> bool {
        let pass = state
            .row
            .building_on(RUN)
            .is_some_and(|github| github.grant.is_none());
        state.took = Some(Branch::PreCheck { request, pass });
        pass
    }

    fn job(&self, state: &mut State, pick: Pick) {
        state.job = match state.job {
            Job::Queued => {
                if Self::pre_check(state, Request::Job) {
                    Job::CheckingIn(CheckIn::Minting)
                } else {
                    Job::Exited
                }
            }
            Job::CheckingIn(at) => match self.check_in(state, Request::Job, at, pick) {
                Ok(Some(at)) => Job::CheckingIn(at),
                Ok(None) => Job::Building,
                Err(()) => Job::Exited,
            },
            Job::Building | Job::Pushed => match pick {
                Pick::Push => {
                    state.pushed = true;
                    state.took = Some(Branch::Pushed);
                    Job::Pushed
                }
                Pick::ReportBuilt => Job::Reporting(RunEnd::Built),
                Pick::ReportFailed => Job::Reporting(RunEnd::Failed),
                Pick::Quit => {
                    state.took = Some(Branch::Quit);
                    Job::Exited
                }
                Pick::Go
                | Pick::PastBudget
                | Pick::GithubDown
                | Pick::Grant(_)
                | Pick::Mint(_)
                | Pick::Crash => unreachable!("{pick:?} is not offered to a building job"),
            },
            Job::Reporting(end) => {
                // `ployz_store::build::github_report`.
                let ok = state
                    .row
                    .building_on(RUN)
                    .is_some_and(|github| github.grant.is_some() && github.ended.is_none());
                if ok {
                    state.row.github = state.row.github.map(|github| Github {
                        ended: Some(end),
                        ..github
                    });
                }
                state.took = Some(Branch::Reported { end, ok });
                if ok {
                    Job::Finishing(Finish::Read)
                } else {
                    Job::Exited
                }
            }
            Job::Finishing(at) => {
                match self.finish(state, Finisher::Report, GithubLook::Ended, at, pick) {
                    Next::At(at) => Job::Finishing(at),
                    // `store-github-builds.server.ts::recordStoreGithubBuildSteps`: what it returned, or its error, is logged.
                    Next::Returned(_) => Job::Waking,
                }
            }
            Job::Waking => {
                let dropped = state.end_sent;
                let waiting = state.wake();
                state.took = Some(Branch::Woke { waiting, dropped });
                Job::Exited
            }
            Job::Exited => unreachable!("an exited job takes no step"),
        };
        // Its process is gone once GitHub ended the run.
        if state.completed && state.job.between_requests() {
            state.job = Job::Exited;
        }
    }

    fn again(&self, state: &mut State, pick: Pick) {
        state.again = match state.again {
            Again::Unsent => {
                if Self::pre_check(state, Request::Again) {
                    Again::CheckingIn(CheckIn::Minting)
                } else {
                    Again::Returned
                }
            }
            Again::CheckingIn(at) => match self.check_in(state, Request::Again, at, pick) {
                Ok(Some(at)) => Again::CheckingIn(at),
                Ok(None) | Err(()) => Again::Returned,
            },
            Again::Absent | Again::Returned => unreachable!("no second request steps"),
        };
    }

    fn user(&self, state: &mut State) {
        state.user = match state.user {
            User::Idle if self.stop_later => {
                state.deployment = Deployment::Cancelled;
                state.took = Some(Branch::LeftFlight);
                User::Stopping
            }
            User::Idle => {
                // `ployz_store::deployment::lifecycle::cancel`, one locked write.
                state.deployment = Deployment::Cancelled;
                let found = Self::end_github_builds(state);
                state.took = Some(Branch::UserCancelled { found });
                if found { User::Cancelling } else { User::Done }
            }
            User::Stopping => {
                let found = Self::end_github_builds(state);
                state.took = Some(Branch::Stopped {
                    by: Stopper::User,
                    found,
                });
                if found { User::Cancelling } else { User::Done }
            }
            User::Cancelling => {
                state.cancelled = true;
                state.took = Some(Branch::Cancelled(Canceller::Stop(Stopper::User)));
                User::Done
            }
            User::Done => unreachable!("a user who cancelled takes no step"),
        };
    }

    /// The runner's Building report: `ployz_store::build::record`.
    /// It refuses a build a GitHub run holds or ended; otherwise the Servers take
    /// it, and `record` clears a `github` no run holds.
    /// The model's row has none then, so it is left as it was, as `main`'s `record` left it.
    fn servers(&self, state: &mut State) {
        let github = state.row.github.is_some();
        let ok = !github || self.broken.record_ignores_github;
        if ok {
            state.server_on_github |= github;
            state.swapped |= state.recorded != Commit::Frozen;
            state.row.status = Status::Building;
        }
        state.servers_refused |= !ok;
        state.took = Some(Branch::ServersReported { ok });
        state.servers = Servers::Done;
    }

    fn github(state: &mut State) {
        let killed = state.job.between_requests();
        state.completed = true;
        if killed {
            state.job = Job::Exited;
        }
        // The `workflow_run` webhook (`dashboard/src/routes/api/github/-webhook.handler.ts::handleGithubWebhookRequest`).
        state.wake();
        state.took = Some(Branch::RunCompleted { killed });
    }

    /// The ways `who` can step from `state`.
    fn offers(&self, state: &State, who: Who) -> Vec<Pick> {
        let grant_reads = || {
            vec![
                Pick::Grant(GrantRead::Pushed),
                Pick::Grant(GrantRead::Refused),
                Pick::Grant(GrantRead::Unreachable),
            ]
        };
        let mints = |at: CheckIn| {
            let mut mints = vec![
                Pick::Mint(Mint::Minted),
                Pick::Mint(Mint::Old),
                Pick::Mint(Mint::Enforced),
                Pick::Mint(Mint::Fails),
            ];
            if at == CheckIn::Minting {
                mints.push(Pick::Mint(Mint::Departing));
            }
            mints
        };
        match who {
            Who::Walk => match state.walk {
                Walk::Start(_) => vec![Pick::Go],
                Walk::Open(check) if check < MAX_CHECKS => vec![Pick::Go],
                Walk::Open(_) | Walk::Done | Walk::GaveUp => Vec::new(),
                Walk::Waiting { .. } => vec![Pick::Go],
                Walk::Checking { at, .. } => {
                    let mut picks = match at {
                        At::Deployment { grant: true, .. }
                            if state.deployment == Deployment::Queued =>
                        {
                            vec![Pick::Go, Pick::PastBudget]
                        }
                        At::AskingGithub { .. } if state.completed => {
                            vec![Pick::Go, Pick::GithubDown]
                        }
                        At::Finishing {
                            at: Finish::Inspect { .. },
                            ..
                        } => grant_reads(),
                        At::Read
                        | At::Deployment { .. }
                        | At::Stopping
                        | At::StopCancel
                        | At::BudgetCancel
                        | At::AskingGithub { .. }
                        | At::Finishing { .. }
                        | At::LimitCancel { .. } => vec![Pick::Go],
                    };
                    if at != At::Read && state.crashes < self.crashes {
                        picks.push(Pick::Crash);
                    }
                    picks
                }
            },
            Who::Job => match state.job {
                Job::Queued
                | Job::CheckingIn(CheckIn::Unstarted(_) | CheckIn::Committing)
                | Job::Reporting(_)
                | Job::Finishing(Finish::Read | Finish::Settle(_))
                | Job::Waking => vec![Pick::Go],
                Job::CheckingIn(at @ (CheckIn::Minting | CheckIn::MovingOn)) => mints(at),
                // A lost grant admits no push (`ployzd_core::management::build_grant::BuildGrants::admit`).
                Job::Building if state.lost => vec![Pick::ReportFailed, Pick::Quit],
                Job::Building => vec![Pick::Push, Pick::ReportFailed, Pick::Quit],
                Job::Pushed => vec![Pick::ReportBuilt, Pick::Quit],
                Job::Finishing(Finish::Inspect { .. }) => grant_reads(),
                Job::Exited => Vec::new(),
            },
            Who::Again => match state.again {
                Again::Unsent if !state.completed && state.job != Job::Exited => vec![Pick::Go],
                Again::CheckingIn(at @ (CheckIn::Minting | CheckIn::MovingOn)) => mints(at),
                Again::CheckingIn(CheckIn::Unstarted(_) | CheckIn::Committing) => vec![Pick::Go],
                Again::Unsent | Again::Absent | Again::Returned => Vec::new(),
            },
            Who::User => match state.user {
                User::Idle | User::Stopping | User::Cancelling => vec![Pick::Go],
                User::Done => Vec::new(),
            },
            Who::Github => {
                if !state.completed && (state.cancelled || state.job == Job::Exited) {
                    vec![Pick::Go]
                } else {
                    Vec::new()
                }
            }
            Who::Servers => {
                if state.servers == Servers::Idle
                    && state.walk == Walk::Done
                    && matches!(state.row.status, Status::Pending | Status::Building)
                {
                    vec![Pick::Go]
                } else {
                    Vec::new()
                }
            }
            Who::Delayed => {
                if state.delayed {
                    vec![Pick::Go]
                } else {
                    Vec::new()
                }
            }
            Who::Clock => {
                let opened = matches!(
                    state.walk,
                    Walk::Open(1..) | Walk::Waiting { .. } | Walk::Checking { .. }
                );
                if opened && state.limit_owed && !state.window_over {
                    vec![Pick::Go]
                } else {
                    Vec::new()
                }
            }
            // A grant the row records can be lost while the build is on GitHub; a lost grant
            // that no read follows changes nothing the model holds.
            Who::Machine => {
                let granted = state
                    .row
                    .building_on(RUN)
                    .is_some_and(|github| github.grant.is_some());
                if granted && !state.lost {
                    vec![Pick::Go]
                } else {
                    Vec::new()
                }
            }
        }
    }
}

impl Model for BuildHandoff {
    type State = State;
    type Action = Action;

    /// The run was dispatched and `githubDispatched` committed it (`store-github-builds.server.ts::prepareStoreGithubBuild`,
    /// `ployz_store::build::github_dispatched`); the walk's first `github-open` is next.
    /// The other state is the retried record: the build is still waiting, the first try's
    /// hand-off of `RUN` is still running, and the record step's own write of `RUN` is next. The
    /// checker explores the last start state first, so a story starts from the first try
    /// wherever both reach a state at the same depth.
    fn init_states(&self) -> Vec<State> {
        let first = State {
            deployment: Deployment::Queued,
            row: Row {
                status: Status::Building,
                github: Some(Github {
                    run: RUN,
                    grant: None,
                    ended: None,
                }),
                skipped: false,
            },
            pushed: false,
            lost: false,
            cancelled: false,
            completed: false,
            window_over: false,
            limit_owed: true,
            end_sent: false,
            walk: Walk::Open(0),
            job: Job::Queued,
            again: if self.requests > 1 {
                Again::Unsent
            } else {
                Again::Absent
            },
            user: User::Idle,
            crashes: 0,
            limit_took: false,
            limit_waited: false,
            granted_after_cancel: false,
            grant_replaced: false,
            recorded: Commit::Frozen,
            swapped: false,
            key_after_cancel: false,
            retried: false,
            delayed: false,
            servers: Servers::Idle,
            server_on_github: false,
            servers_refused: false,
            took: None,
        };
        let retried = State {
            row: Row {
                status: Status::Pending,
                github: None,
                skipped: false,
            },
            walk: Walk::Start(Start::HandOff),
            retried: true,
            delayed: true,
            ..first
        };
        vec![retried, first]
    }

    /// Each actor's ways to step, in the order walk, job, second request, user, GitHub, the
    /// grant's Machine. The order decides only which of the shortest paths a story shows.
    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for who in [
            Who::Walk,
            Who::Job,
            Who::Again,
            Who::User,
            Who::Github,
            Who::Machine,
            Who::Servers,
            Who::Delayed,
            Who::Clock,
        ] {
            actions.extend(
                self.offers(state, who)
                    .into_iter()
                    .map(|pick| Action { who, pick }),
            );
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = *last;
        state.took = None;
        match action.who {
            Who::Walk => self.walk(&mut state, action.pick),
            Who::Job => self.job(&mut state, action.pick),
            Who::Again => self.again(&mut state, action.pick),
            Who::User => self.user(&mut state),
            Who::Github => Self::github(&mut state),
            Who::Machine => {
                state.lost = true;
                state.took = Some(Branch::GrantLost);
            }
            Who::Servers => self.servers(&mut state),
            Who::Delayed => {
                let recorded = Self::hand_off(&mut state, Commit::Frozen, false);
                state.delayed = false;
                state.took = Some(Branch::DelayedHandOff(recorded));
            }
            Who::Clock => {
                state.window_over = true;
                state.took = Some(Branch::WindowRanOut);
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(STARTED_RUN_KEPT, |_, state: &State| !state.limit_took),
            Property::always(NO_GRANT_AFTER_CANCEL, |_, state: &State| {
                !state.granted_after_cancel
            }),
            Property::always(ONE_GRANT_PER_RUN, |_, state: &State| !state.grant_replaced),
            Property::always(NO_SERVER_ON_GITHUB_BUILD, |_, state: &State| {
                !state.server_on_github
            }),
            Property::always(SERVERS_REPORT_LANDS, |_, state: &State| {
                !state.servers_refused
            }),
            Property::always(FROZEN_COMMIT_KEPT, |_, state: &State| !state.swapped),
            Property::always(NO_KEY_FOR_CANCELLED, |_, state: &State| {
                !state.key_after_cancel
            }),
        ];
        properties.extend(harness::sometimes(COVERAGE, self));
        properties
    }
}

const STARTED_RUN_KEPT: &str = "the start limit never ends a run whose check-in committed, nor cancels one while it holds the build";
const NO_GRANT_AFTER_CANCEL: &str = "no check-in commits for a Deployment the user cancelled";
const ONE_GRANT_PER_RUN: &str = "no check-in commits over a grant the run already recorded";
const NO_SERVER_ON_GITHUB_BUILD: &str = "no Server's report lands on a build a GitHub run holds";
const FROZEN_COMMIT_KEPT: &str =
    "every dispatch, check-in's grant and the Servers' build name the commit the Deployment froze";
const NO_KEY_FOR_CANCELLED: &str = "a check-in for a cancelled Deployment gets no grant's key";
/// A refused report stops the Deployment runner, and the Deployment lapses Unknown.
const SERVERS_REPORT_LANDS: &str =
    "record never refuses the Servers' report on a build the walk left them";

/// How the walk calls `finish` for `look`.
fn call(look: GithubLook) -> String {
    format!("finish(\"{}\")", code(look))
}

/// The name a story gives `who`.
fn name(who: Who) -> &'static str {
    match who {
        Who::Walk => "Cloud walk",
        Who::Job => "Runner",
        Who::Again => "Runner's second check-in",
        Who::User => "User",
        Who::Github => "GitHub",
        Who::Machine => "Grant's Machine",
        Who::Servers => "Deployment runner",
        Who::Delayed => "First try's hand-off",
        Who::Clock => "Clock",
    }
}

fn status(status: Status) -> &'static str {
    match status {
        Status::Pending => "pending",
        Status::Building => "building",
        Status::Built => "built",
        Status::Failed => "failed",
    }
}

/// The Store row, as a story prints it.
fn row(row: Row) -> String {
    let github = row.github.map_or_else(
        || "none".to_owned(),
        |github| {
            let grant = match github.grant {
                None => "no grant".to_owned(),
                Some(Request::Job) => "grant".to_owned(),
                Some(Request::Again) => "second grant".to_owned(),
            };
            let ended = match github.ended {
                None => String::new(),
                Some(RunEnd::Built) => ", ended Built".to_owned(),
                Some(RunEnd::Failed) => ", ended Failed".to_owned(),
            };
            format!("run {}, {grant}{ended}", github.run.0)
        },
    );
    format!(
        "{}, github {github}{}",
        status(row.status),
        if row.skipped { ", github_skipped" } else { "" }
    )
}

/// The start state in the code's words.
fn start(state: &State) -> String {
    if state.retried {
        "start: a retried record: the start's githubDispatched timed out with its write still running (`ployz_client::sdk::store_call::bounded`), so the record runs in a step of its own, never asking GitHub again (`store-deployment.inngest.ts::startGithubBuilds`); its write of the same run is next".to_owned()
    } else {
        "start: the run was dispatched, and the walk's github-open-0 is next".to_owned()
    }
}

/// `path` in the code's words: each step, then the Store row, the run, and each actor.
fn story(model: &BuildHandoff, path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    // Stateright pairs each state with the action taken from it; the row lists the action
    // that led to the state instead, so the last row shows the broken state.
    let mut led_by: Option<(State, Action)> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(
            || start(state),
            |(before, action)| reads_as(model, &before, action, state),
        );
        let what = if model.broken == Broken::default() {
            what.replace(" (under Broken)", "")
        } else {
            what
        };
        led_by = action.map(|action| (*state, action));
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    row: {}{} | Deployment: {:?} | run: {}{}{}{} | walk: {:?} | job: {:?}{}",
            row(state.row),
            match state.recorded {
                Commit::Frozen => "",
                Commit::Moved => ", commit the moved head",
            },
            state.deployment,
            if state.completed {
                "completed"
            } else {
                "running"
            },
            if state.cancelled { ", cancel sent" } else { "" },
            if state.pushed { ", pushed" } else { "" },
            if state.lost { ", grant lost" } else { "" },
            state.walk,
            state.job,
            match state.again {
                Again::Absent => String::new(),
                Again::Unsent | Again::CheckingIn(_) | Again::Returned => {
                    format!(" | second check-in: {:?}", state.again)
                }
            },
        );
    }
    story
}

/// What one step did, in the code's words.
fn reads_as(model: &BuildHandoff, before: &State, action: Action, after: &State) -> String {
    let who = name(action.who);
    let check = match before.walk {
        Walk::Open(check) | Walk::Waiting { check, .. } | Walk::Checking { check, .. } => check,
        Walk::Start(_) | Walk::Done | Walk::GaveUp => 0,
    };
    let Some(branch) = after.took else {
        return format!("{who}: {action:?}");
    };
    let what = match branch {
        Branch::Open { open: true } => format!(
            "github-open-{check}: heldGithubBuild finds it building (`store-github-builds.server.ts::storeGithubBuildOpen`), and github-wait-{check} starts (`store-deployment.inngest.ts::walkGithub`)"
        ),
        Branch::Open { open: false } => format!(
            "github-open-{check}: heldGithubBuild finds it no longer building, and walkGithub returns"
        ),
        Branch::WaitEnded { until, woken } => format!(
            "github-wait-{check}, timing out {}, {}; github-check-{check} starts with startLimit {} (`store-deployment.inngest.ts::walkGithub`)",
            match until {
                Until::WindowEnd => "at the start window's end",
                Until::Now => "after START_LOOK_NOW",
                Until::Interval => "after GITHUB_CHECK_INTERVAL",
            },
            if woken { "returns the run's event" } else { "times out" },
            matches!(after.walk, Walk::Checking { seen: Seen { start_limit: true, .. }, .. }),
        ),
        Branch::WindowRanOut => "the start window runs out".to_owned(),
        Branch::Looked {
            held: false,
            rerun,
            ..
        } => format!(
            "github-check-{check}{}: heldGithubBuild finds the build no longer building, and it returns done (`store-github-builds.server.ts::checkStoreGithubBuild`)",
            if rerun { ", run again" } else { "" }
        ),
        Branch::Looked {
            held: true,
            grant,
            rerun,
        } => format!(
            "github-check-{check}{}: heldGithubBuild reads it building, {} (`store-github-builds.server.ts::checkStoreGithubBuild`)",
            if rerun { ", run again" } else { "" },
            if grant {
                "checked in"
            } else {
                "with build.grant === null"
            }
        ),
        Branch::DeploymentCancelled => "github-check: the Deployment is no longer queued or running, so cancelStoreGithubBuilds runs (`store-github-builds.server.ts::checkStoreGithubBuild`)".to_owned(),
        Branch::PastBudget => "github-check: the run is past GITHUB_RUN_BUDGET_MS since it checked in (`store-github-builds.server.ts::checkStoreGithubBuild`)".to_owned(),
        Branch::ReportedEnded => "github-check: the Deployment is queued (`store-github-builds.server.ts::checkStoreGithubBuild`); build.ended is set, so it calls finish(\"ended\")".to_owned(),
        Branch::StillQueued { .. } => "github-check: the Deployment is queued (`store-github-builds.server.ts::checkStoreGithubBuild`), and the installation is usable; runEnded is next".to_owned(),
        Branch::Asked {
            grant,
            ended,
            github_unreachable,
            start_limit,
            ..
        } => {
            let read = if github_unreachable {
                "GitHub can't be reached, which runEnded reads as running"
            } else if ended {
                "runEnded says the run completed"
            } else {
                "runEnded says the run is still running"
            };
            let then = match (grant, ended, start_limit) {
                (false, true, _) => format!("it calls {} (`store-github-builds.server.ts::checkStoreGithubBuild`)", call(GithubLook::Ended)),
                (false, false, false) => "the start window hasn't run out, so it returns waiting (`store-github-builds.server.ts::checkStoreGithubBuild`)".to_owned(),
                (false, false, true) => format!("at the start limit it calls {} (`store-github-builds.server.ts::checkStoreGithubBuild`)", call(GithubLook::StartLimit)),
                (true, true, _) => format!("it calls {} (`store-github-builds.server.ts::checkStoreGithubBuild`)", call(GithubLook::Ended)),
                (true, false, _) => "it returns waiting (`store-github-builds.server.ts::checkStoreGithubBuild`)".to_owned(),
            };
            format!("github-check: {read}; {then}")
        }
        Branch::Cancelled(Canceller::Budget) => "github-check: the budget's settle owed the run its cancel, and cancelOwed cancels it on GitHub (`store-github-builds.server.ts::checkStoreGithubBuild::finish`)".to_owned(),
        Branch::Cancelled(Canceller::StartLimit) => {
            let waiting = matches!(after.walk, Walk::Open(_));
            format!(
                "github-check: {} cancelOwed cancels the run on GitHub (`store-github-builds.server.ts::checkStoreGithubBuild::finish`){}",
                if waiting {
                    "finish answered waiting, and (under Broken) with no waiting return or owed gate"
                } else if model.broken.cancel_ignores_done {
                    "finish answered done, and (under Broken) with no owed gate"
                } else {
                    "the start limit's settle owed the run its cancel, so"
                },
                if before.row.started_on(RUN) {
                    ", though the run holds the build with its check-in committed"
                } else {
                    ""
                }
            )
        }
        Branch::Cancelled(Canceller::Stop(Stopper::Walk)) => "cancelStoreGithubBuilds: cancelOwed cancels the run the Deployment owes (`store-github-builds.server.ts::cancelStoreGithubBuilds`)".to_owned(),
        Branch::Cancelled(Canceller::Stop(Stopper::User)) => "afterWrite: cancelDeploymentOwedRuns cancels the run the cancel's write owed (`config-store.server.ts::afterWrite`, `store-github-builds.server.ts::cancelDeploymentOwedRuns`)".to_owned(),
        Branch::Finish { by, look, step } => {
            let finisher = match (by, look) {
                (Finisher::Report, _) => "the report handler's github_finish(\"ended\") (`store-github-builds.server.ts::recordStoreGithubBuildSteps`)".to_owned(),
                (Finisher::Walk, GithubLook::StartLimit) if model.broken.start_limit_reads_the_grant => "github_finish(\"start_limit\"), settling by the grant as timed_out=true did (under Broken)".to_owned(),
                (Finisher::Walk, look) => format!("github_finish(\"{}\")", code(look)),
            };
            let what = match step {
                FinishStep::PassedOn => "re-reads the build: GitHub passed it on, so it returns Ended(Pending) (`ployz_client::sdk::github_build::github_finish`)".to_owned(),
                FinishStep::NotBuilding(found) => format!("re-reads the build: it is {}, so it returns it (`ployz_client::sdk::github_build::github_finish`)", status(found)),
                FinishStep::Reread { grant: true } => format!(
                    "re-reads the build and finds the grant (`ployz_client::sdk::github_build::github_finish`); {}",
                    if look == GithubLook::StartLimit && by == Finisher::Walk && !model.broken.start_limit_reads_the_grant {
                        "the start limit settles Unstarted whatever it found"
                    } else {
                        "inspect_grant is next (`ployz_client::sdk::github_build::github_finish`)"
                    }
                ),
                FinishStep::Reread { grant: false } => "re-reads the build and finds no grant (`ployz_client::sdk::github_build::github_finish`); it settles Unstarted".to_owned(),
                FinishStep::Inspected(GrantRead::Pushed) => format!(
                    "inspect_grant reads the grant on its Machine: Pushed({}) (`ployz_client::sdk::github_build::grant_read`)",
                    if before.pushed && !before.lost {
                        "Some"
                    } else {
                        "None"
                    }
                ),
                FinishStep::LostPush => "inspect_grant reads the grant on its Machine, which no longer holds it, so the push reads as none: Pushed(None) (`ployzd_core::management::build_grant::BuildGrants::inspect`, `ployz_client::sdk::github_build::grant_read`)".to_owned(),
                FinishStep::Inspected(GrantRead::Refused) => "inspect_grant: the Machine refuses the read (`ployz_client::sdk::github_build::github_finish`)".to_owned(),
                FinishStep::Inspected(GrantRead::Unreachable) => "inspect_grant: the grant's Machine can't be reached".to_owned(),
                FinishStep::WaitsForMachine => "inspect_grant: the grant's Machine can't be reached, and at an Ended look it answers Waiting (`ployz_client::sdk::github_build::github_finish`)".to_owned(),
                FinishStep::Settled(end) => format!(
                    "settle: github_end accepts {end} from the run that holds the build, and writes it {}",
                    status(after.row.status)
                ),
                FinishStep::Refused(end) => format!(
                    "settle: github_end refuses {end}{}",
                    match end {
                        End::Unstarted(_) if before.row.started_on(RUN) => ": the run checked in, so github_finish answers Waiting",
                        End::Unstarted(_) => ": the run no longer holds the build, so github_finish answers Waiting",
                        End::Built | End::Failed(_) | End::Skipped(_) => ", and github_finish returns the conflict",
                    }
                ),
            };
            format!("{finisher}: {what}")
        }
        Branch::StepFailed { crash, retried } => format!(
            "github-check-{check}: {}; {}",
            if crash {
                "the step dies after its last effect landed"
            } else {
                "storeTry fails the step with the Store's conflict"
            },
            if retried {
                "Inngest runs the step again (`store-deployment.inngest.ts::createRunStoreDeployment`)"
            } else {
                "no retry is left, so the function fails and onFailure runs (`store-deployment.inngest.ts::createRunStoreDeployment`)"
            }
        ),
        Branch::LeftFlight => "the Deployment leaves flight (under stop_later: failStoreDeploymentUnrun's write), its GitHub builds untouched until a later github_stop (`store-deployment.inngest.ts::createRunStoreDeployment`)".to_owned(),
        Branch::Stopped { found, .. } => format!(
            "cancelStoreGithubBuilds: github_stop, in one locked write, {} (`ployz_store::build::github_stop`, `ployz_store::build::end_github_builds`)",
            if found {
                "fails the build \"cancelled\" and owes its run a cancel"
            } else {
                "finds no run holding the build"
            }
        ),
        Branch::PreCheck { pass: true, .. } => "check-in: heldGithubBuild and github_authorize read it building with no grant, so the pre-check passes (`store-github-builds.server.ts::checkInStoreGithubBuild`, `ployz_client::sdk::github_build::github_check_in`)".to_owned(),
        Branch::PreCheck { pass: false, .. } => "check-in: the pre-check finds it passed on, settled or checked in, and returns conflict (`store-github-builds.server.ts::checkInStoreGithubBuild`, `ployz_client::sdk::github_build::github_check_in`)".to_owned(),
        Branch::Minted { mint: Mint::Minted, .. } => format!(
            "check-in: the Machine mints a Build Grant (`ployz_client::sdk::github_build::github_check_in`){}",
            if model.broken.key_before_commit {
                ", and the runner gets its key now, before the Store commits (under Broken)"
            } else {
                ""
            }
        ),
        Branch::Minted { mint: Mint::Old, .. } => "check-in: mint answers None for an old Action or Machine and a sealed value (`ployz_client::sdk::github_build::github_check_in`, `minting`)".to_owned(),
        Branch::Minted { mint: Mint::Enforced, .. } => "check-in: an enforcing Machine refuses the mint of a build Cloud starts (`ployz_client::sdk::github_build::github_check_in`)".to_owned(),
        Branch::Minted { mint: Mint::Fails, .. } => "check-in: the mint fails, and the check-in returns the error (`ployz_client::sdk::github_build::github_check_in`)".to_owned(),
        Branch::Minted { mint: Mint::Departing, .. } => "check-in: a leaving Machine refuses the mint, which moves on once to another Server (`ployz_client::sdk::github_build::mint_off_departing`)".to_owned(),
        Branch::CheckInEnded { why, ok, .. } => format!(
            "check-in: {}'s github_end Unstarted {} (`ployz_client::sdk::github_build::github_check_in`)",
            if why == Why::OldMint {
                "the old-mint skip"
            } else {
                "the enforcing Machine's refusal"
            },
            match (why, ok) {
                (_, true) => "passes the build on",
                (Why::OldMint, false) => "is refused",
                (_, false) => "is refused, and the check-in ignores that",
            },
        ),
        Branch::CheckedIn { ok: true, .. } => format!(
            "check-in: the Store's github_check_in finds the run holding the build{}, and sets the grant and checked_in_at (`ployz_store::build::github_check_in`); the runner gets its grant and build secrets (`ployz_client::sdk::github_build::github_check_in`)",
            if model.broken.check_in_unguarded {
                " and, its guard gone (under Broken), commits"
            } else {
                ", in flight with no grant"
            }
        ),
        Branch::CheckedIn { ok: false, .. } => "check-in: the Store's github_check_in refuses \"no longer wanted\", and the minted grant goes unrecorded (`ployz_store::build::github_check_in`, `ployz_client::sdk::github_build::github_check_in`)".to_owned(),
        Branch::Pushed => "the runner pushes its image into the grant's Machine".to_owned(),
        Branch::GrantLost => "the Machine no longer holds the grant: it expired after GRANT_LIFETIME, the daemon restarted, or a key change ended a Full caller's grant (`ployzd_core::management::build_grant`, `ployzd_core::management::build_grant::BuildGrants::inspect`)".to_owned(),
        Branch::Reported { end, ok } => format!(
            "the final Build Steps report, {end:?}: github_report {} (`store-github-builds.server.ts::recordStoreGithubBuildSteps`, `ployz_store::build::github_report`)",
            if ok {
                "records the run's end"
            } else {
                "refuses it, the run no longer holding the build"
            }
        ),
        Branch::Quit => "the job stops before its final report".to_owned(),
        Branch::Woke { waiting, dropped } => format!(
            "the report handler sends the run's event (`store-github-builds.server.ts::recordStoreGithubBuildSteps`){}",
            if dropped {
                ", which sendEventAtMostOnce drops: its one wake already went"
            } else if waiting {
                ", which the walk's wait receives"
            } else {
                ", which no wait receives"
            }
        ),
        Branch::UserCancelled { found } => format!(
            "cancel turns the queued Deployment Cancelled and, in the same write, {} (`ployz_store::deployment::lifecycle::cancel`, `ployz_store::build::end_github_builds`)",
            if found {
                "fails the build \"cancelled\", owing its run a cancel; afterWrite's cancelDeploymentOwedRuns is next"
            } else {
                "finds no run holding the build"
            }
        ),
        Branch::ServersReported { ok: true } => format!(
            "run-deployment: record takes the Servers' Building report (`ployz_store::build::record`){}",
            if before.row.github.is_some() {
                ", though a GitHub run holds the build (under Broken)"
            } else {
                ""
            }
        ),
        Branch::ServersReported { ok: false } => "run-deployment: record refuses the Servers' Building report, since a GitHub run holds the build (`ployz_store::build::record`)".to_owned(),
        Branch::StartRead { follows: true } => "github-record: after the refused write, heldRun reads the build again and finds the run holding it, so the walk follows it (`store-github-builds.server.ts::recordStoreGithubBuild`)".to_owned(),
        Branch::StartRead { follows: false } => "github-record: after the refused write, heldRun finds no run holding the build, so the step answers done (`store-github-builds.server.ts::recordStoreGithubBuild`); walkGithub returns".to_owned(),
        Branch::HandOff(Recorded::Wrote) => format!(
            "github-record: github_dispatched hands the waiting build to the run{}, and the walk follows it (`ployz_store::build::github_dispatched`)",
            if model.broken.retry_reads_head {
                ", recording the branch head read again, not the Deployment's commit (under Broken)"
            } else {
                ", recording the commit the Deployment froze"
            }
        ),
        Branch::HandOff(Recorded::Held) => "github-record: github_dispatched finds the first try's write of the same run holding the build and answers held, so the walk follows it (`ployz_store::build::github_dispatched`)".to_owned(),
        Branch::HandOff(Recorded::Refused) => format!(
            "github-record: github_dispatched refuses the run{} and owes it a cancel, which recordRun makes (`ployz_store::build::github_dispatched`, `store-github-builds.server.ts::recordStoreGithubBuild`){}",
            if model.broken.start_leaves_held_run && before.row.building_on(RUN).is_some() {
                ", though it holds the build (under Broken),"
            } else {
                ", since the build is no longer waiting,"
            },
            if model.broken.start_leaves_held_run {
                "; the step answers done without reading the build again (under Broken), so walkGithub returns"
            } else {
                "; heldRun reads the build again"
            }
        ),
        Branch::DelayedHandOff(Recorded::Wrote) => "the first try's githubDispatched commits: github_dispatched hands the waiting build to the first try's run".to_owned(),
        Branch::DelayedHandOff(Recorded::Held) => "the first try's githubDispatched finds the retry's write of the same run holding the build, and changes nothing (`ployz_store::build::github_dispatched`)".to_owned(),
        Branch::DelayedHandOff(Recorded::Refused) => "the first try's githubDispatched is refused, since the build is no longer waiting, and owes the run a cancel (`ployz_store::build::github_dispatched`)".to_owned(),
        Branch::RunCompleted { killed } => format!(
            "the run completes{}; its workflow_run webhook sends the run's event (`dashboard/src/routes/api/github/-webhook.handler.ts::handleGithubWebhookRequest`)",
            if killed { " and its job ends" } else { "" }
        ),
    };
    format!("{who}: {what}")
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{
        self, Narrated, breaks, breaks_where, check, first_break, follow_from, last,
    };

    type Path = harness::Path<BuildHandoff>;

    impl Narrated for BuildHandoff {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(self, path)
        }
    }

    /// Steps `actions` from the first try's start state.
    fn follow(model: BuildHandoff, actions: &[Action]) -> Path {
        let start = model
            .init_states()
            .into_iter()
            .find(|state| !state.retried)
            .expect("the first try's start state");
        follow_from(model, start, actions)
    }

    /// The code: one run, one check-in request, one crash.
    fn code() -> BuildHandoff {
        BuildHandoff {
            requests: 1,
            crashes: 1,
            broken: Broken::default(),
            stop_later: false,
        }
    }

    /// The code, with the Deployment leaving flight before its builds stop.
    fn stops_later(model: BuildHandoff) -> BuildHandoff {
        BuildHandoff {
            stop_later: true,
            ..model
        }
    }

    fn code_without(broken: Broken) -> BuildHandoff {
        BuildHandoff { broken, ..code() }
    }

    /// The start limit before it passed its look: `github_finish(timed_out=true)` settles by
    /// the grant. The finding's tests run on it.
    const TIMED_OUT: Broken = Broken {
        unstarted_ignores_grant: false,
        check_in_unguarded: false,
        cancel_ignores_done: false,
        start_limit_reads_the_grant: true,
        record_ignores_github: false,
        start_leaves_held_run: false,
        retry_reads_head: false,
        key_before_commit: false,
    };

    fn timed_out() -> BuildHandoff {
        code_without(TIMED_OUT)
    }

    /// The branch each step took, in order.
    fn branches(path: &Path) -> Vec<Branch> {
        path.iter()
            .skip(1)
            .filter_map(|(state, _)| state.took)
            .collect()
    }

    /// `first` is taken before `then` on `path`.
    fn before(path: &Path, first: impl Fn(Branch) -> bool, then: impl Fn(Branch) -> bool) -> bool {
        let taken = branches(path);
        let Some(at) = taken.iter().position(|branch| first(*branch)) else {
            return false;
        };
        taken.iter().skip(at + 1).any(|branch| then(*branch))
    }

    const fn walk(pick: Pick) -> Action {
        Action {
            who: Who::Walk,
            pick,
        }
    }

    const fn job(pick: Pick) -> Action {
        Action {
            who: Who::Job,
            pick,
        }
    }

    const GO: Pick = Pick::Go;

    /// The finding. The walk opens, its first wait times out, and the start limit's look
    /// reads the build with no grant. The runner's pre-check passes, the Machine mints, and
    /// the Store's `github_check_in` commits. The look reads the Deployment queued and GitHub
    /// says the run is running, so it calls `finish("start_limit")`. Settling by the grant,
    /// `github_finish` re-reads and finds the grant, `inspect_grant` reads nothing pushed, and
    /// the end is Skipped "the run ran out of time", which `github_end` accepts. Cloud then
    /// cancels the run.
    const THE_FINDING: [Action; 12] = [
        walk(GO),
        walk(GO),
        walk(GO),
        job(GO),
        job(Pick::Mint(Mint::Minted)),
        job(GO),
        walk(GO),
        walk(GO),
        walk(GO),
        walk(Pick::Grant(GrantRead::Pushed)),
        walk(GO),
        walk(GO),
    ];

    fn the_limit_read_no_grant(branch: Branch) -> bool {
        matches!(
            branch,
            Branch::Looked {
                held: true,
                grant: false,
                ..
            }
        )
    }

    fn the_check_in_committed(branch: Branch) -> bool {
        matches!(branch, Branch::CheckedIn { ok: true, .. })
    }

    /// The finding, with the start limit settling by the grant. The replay shows the schedule
    /// step by step, through the cancel. The checker's first path to a broken state then shows
    /// the same race: the start limit's read found no grant, a check-in committed after it,
    /// and the start limit's own settle ended the run.
    #[test]
    fn timed_out_passes_on_a_run_that_checked_in() {
        let path = follow(timed_out(), &THE_FINDING);
        assert!(before(
            &path,
            the_limit_read_no_grant,
            the_check_in_committed
        ));
        let settled = path.get(path.len() - 2).expect("the settle's state").0;
        assert_eq!(
            settled.took,
            Some(Branch::Finish {
                by: Finisher::Walk,
                look: GithubLook::StartLimit,
                step: FinishStep::Settled(End::Skipped(Why::RanOutOfTime)),
            })
        );
        assert!(settled.limit_took);
        assert_eq!(settled.row.status, Status::Pending);
        assert!(settled.row.skipped);
        let after = last(&path);
        assert_eq!(after.took, Some(Branch::Cancelled(Canceller::StartLimit)));
        assert!(after.cancelled);
        assert_eq!(after.walk, Walk::Done);
        assert_eq!(
            after.job,
            Job::Building,
            "the runner holds its grant and secrets"
        );

        let found = breaks(timed_out(), STARTED_RUN_KEPT);
        assert!(before(
            &found,
            the_limit_read_no_grant,
            the_check_in_committed
        ));
        assert!(matches!(
            last(&found).took,
            Some(Branch::Finish {
                by: Finisher::Walk,
                look: GithubLook::StartLimit,
                step: FinishStep::Settled(End::Skipped(Why::RanOutOfTime) | End::Failed(_)),
            })
        ));
    }

    /// The same race, with the grant's Machine unreachable: `timed_out` fails the build, and
    /// Cloud cancels the run.
    #[test]
    fn timed_out_fails_a_run_that_checked_in_when_its_machine_is_unreachable() {
        let found = breaks_where(timed_out(), STARTED_RUN_KEPT, |path| {
            last(path).took
                == Some(Branch::Finish {
                    by: Finisher::Walk,
                    look: GithubLook::StartLimit,
                    step: FinishStep::Settled(End::Failed(Why::Unreachable)),
                })
        });
        assert!(before(
            &found,
            the_limit_read_no_grant,
            the_check_in_committed
        ));
        assert_eq!(last(&found).row.status, Status::Failed);
    }

    /// Settling by the grant breaks only `STARTED_RUN_KEPT`, and reaches every row.
    #[test]
    fn timed_out_breaks_only_the_finding() {
        let model = timed_out();
        let checker = check(model);
        println!("timed out: {} states", checker.unique_state_count());
        assert!(checker.discovery(STARTED_RUN_KEPT).is_some());
        for property in [
            NO_GRANT_AFTER_CANCEL,
            ONE_GRANT_PER_RUN,
            NO_SERVER_ON_GITHUB_BUILD,
            SERVERS_REPORT_LANDS,
            FROZEN_COMMIT_KEPT,
            NO_KEY_FOR_CANCELLED,
        ] {
            assert!(checker.discovery(property).is_none(), "{property} breaks");
        }
        harness::assert_reached(COVERAGE, &model, &checker);
    }

    /// The code holds every `always` property, and reaches every row it can.
    #[test]
    fn the_code_keeps_a_started_run() {
        let checker = check(code());
        println!("the code: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// The finding's schedule on the code: the start limit's Unstarted is refused, the walk
    /// waits, and the run stays checked in.
    #[test]
    fn the_start_limit_waits_for_the_finding_s_run() {
        let schedule = THE_FINDING
            .get(..THE_FINDING.len() - 3)
            .expect("the finding up to its re-read")
            .iter()
            .copied()
            .chain([walk(GO)])
            .collect::<Vec<_>>();
        let path = follow(code(), &schedule);
        let after = last(&path);
        assert_eq!(
            after.took,
            Some(Branch::Finish {
                by: Finisher::Walk,
                look: GithubLook::StartLimit,
                step: FinishStep::Refused(End::Unstarted(Why::NoRunnerInTime)),
            })
        );
        assert!(after.limit_waited && !after.limit_took);
        assert_eq!(after.walk, Walk::Open(1));
        assert!(!after.cancelled);
        assert!(after.row.started_on(RUN));
    }

    /// A run that checked in inside the start limit's window is settled by a later look: an
    /// Ended look once it reported, or the budget.
    #[test]
    fn a_later_look_ends_the_run_the_start_limit_waited_for() {
        for (row, look) in [
            (
                "after the start limit waited for a run that checked in, an Ended look settles it",
                GithubLook::Ended,
            ),
            (
                "after the start limit waited for a run that checked in, the budget settles it",
                GithubLook::Budget,
            ),
        ] {
            let path = breaks(code(), row);
            assert!(settled_by(&last(&path), Finisher::Walk, look));
            assert!(before(
                &path,
                |branch| branch
                    == Branch::Finish {
                        by: Finisher::Walk,
                        look: GithubLook::StartLimit,
                        step: FinishStep::Refused(End::Unstarted(Why::NoRunnerInTime)),
                    },
                |branch| matches!(
                    branch,
                    Branch::Finish {
                        by: Finisher::Walk,
                        step: FinishStep::Settled(_),
                        ..
                    }
                ),
            ));
        }
    }

    /// The start limit on each state its re-read can find. It settles only a run that never
    /// checked in; on the rest it changes nothing.
    #[test]
    fn the_start_limit_on_each_edge_state() {
        let model = code();
        let start = model
            .init_states()
            .into_iter()
            .find(|state| !state.retried)
            .expect("the first try's start state");
        let building = |grant, ended| Row {
            status: Status::Building,
            github: Some(Github {
                run: RUN,
                grant,
                ended,
            }),
            skipped: false,
        };
        let cases = [
            (
                "no grant",
                building(None, None),
                Finished::Ended {
                    status: Status::Pending,
                    owed: true,
                },
            ),
            (
                "a grant without an end",
                building(Some(Request::Job), None),
                Finished::Waiting,
            ),
            (
                "a grant with its end reported",
                building(Some(Request::Job), Some(RunEnd::Built)),
                Finished::Waiting,
            ),
            (
                "passed on",
                Row {
                    status: Status::Pending,
                    github: None,
                    skipped: true,
                },
                Finished::Ended {
                    status: Status::Pending,
                    owed: false,
                },
            ),
            (
                "built",
                Row {
                    status: Status::Built,
                    ..building(Some(Request::Job), Some(RunEnd::Built))
                },
                Finished::Ended {
                    status: Status::Built,
                    owed: false,
                },
            ),
            (
                "failed",
                Row {
                    status: Status::Failed,
                    ..building(Some(Request::Job), None)
                },
                Finished::Ended {
                    status: Status::Failed,
                    owed: false,
                },
            ),
        ];
        for (what, found, expect) in cases {
            let mut state = State {
                row: found,
                ..start
            };
            let mut at = Finish::Read;
            let returned = loop {
                match model.finish(&mut state, Finisher::Walk, GithubLook::StartLimit, at, GO) {
                    Next::At(next) => at = next,
                    Next::Returned(returned) => break returned,
                }
            };
            assert_eq!(returned, expect, "{what}");
            assert!(!state.limit_took, "{what}");
            if what == "no grant" {
                assert_eq!(state.row.status, Status::Pending, "{what}");
                assert!(state.row.skipped, "{what}");
            } else {
                assert_eq!(state.row, found, "{what} is left as it was");
            }
        }
        // `github_end` decides Unstarted for the run it is given; another run's build is not
        // that run's (`ployz_store::build::BuildRow::building_on`, `ployz_store::build::github_end`).
        let mut state = State {
            row: Row {
                github: Some(Github {
                    run: Run(1),
                    grant: None,
                    ended: None,
                }),
                ..start.row
            },
            ..start
        };
        let theirs = state.row;
        assert_eq!(
            state.github_end(Broken::default(), RUN, End::Unstarted(Why::NoRunnerInTime)),
            Err(())
        );
        assert_eq!(state.row, theirs, "another run's build is left as it was");
    }

    /// Without the Unstarted grant guard, the start limit passes on a run that checked in.
    #[test]
    fn the_start_limit_needs_the_unstarted_guard() {
        let path = breaks(
            code_without(Broken {
                unstarted_ignores_grant: true,
                ..Broken::default()
            }),
            STARTED_RUN_KEPT,
        );
        assert_eq!(
            last(&path).took,
            Some(Branch::Finish {
                by: Finisher::Walk,
                look: GithubLook::StartLimit,
                step: FinishStep::Settled(End::Unstarted(Why::NoRunnerInTime)),
            })
        );
    }

    /// Settling by the grant needs the guard too: a check-in that commits after
    /// `github_finish`'s re-read found no grant is what its Unstarted conflicts with.
    #[test]
    fn timed_out_needs_the_unstarted_guard() {
        let path = breaks_where(
            code_without(Broken {
                unstarted_ignores_grant: true,
                ..TIMED_OUT
            }),
            STARTED_RUN_KEPT,
            |path| {
                matches!(
                    last(path).took,
                    Some(Branch::Finish {
                        step: FinishStep::Settled(End::Unstarted(_)),
                        ..
                    })
                )
            },
        );
        assert!(before(
            &path,
            |branch| matches!(
                branch,
                Branch::Finish {
                    step: FinishStep::Reread { grant: false },
                    ..
                }
            ),
            the_check_in_committed,
        ));
    }

    /// Without its guard, `github_check_in` commits a check-in for a Deployment no longer in
    /// flight. A user's cancel ends the build in its own write, so the run no longer holds it;
    /// the guard keeps the exits whose builds stop in a later write.
    #[test]
    fn the_check_in_guard_refuses_a_cancelled_deployment() {
        let unguarded = code_without(Broken {
            check_in_unguarded: true,
            ..Broken::default()
        });
        assert!(
            first_break(unguarded, NO_GRANT_AFTER_CANCEL, |_| true, true).is_none(),
            "a user's cancel ends the build in its own write"
        );
        let path = breaks(stops_later(unguarded), NO_GRANT_AFTER_CANCEL);
        assert!(before(
            &path,
            |branch| branch == Branch::LeftFlight,
            the_check_in_committed,
        ));
    }

    /// A Deployment that leaves flight before its builds stop keeps every `always` property.
    #[test]
    fn a_deployment_whose_builds_stop_later_keeps_every_promise() {
        let checker = check(stops_later(code()));
        println!("stops later: {} states", checker.unique_state_count());
        for property in [
            STARTED_RUN_KEPT,
            NO_GRANT_AFTER_CANCEL,
            ONE_GRANT_PER_RUN,
            NO_SERVER_ON_GITHUB_BUILD,
            SERVERS_REPORT_LANDS,
            FROZEN_COMMIT_KEPT,
            NO_KEY_FOR_CANCELLED,
        ] {
            assert!(checker.discovery(property).is_none(), "{property} breaks");
        }
    }

    #[test]
    fn a_cancelled_deployment_s_check_in_gets_no_key() {
        let path = breaks(
            code_without(Broken {
                key_before_commit: true,
                ..Broken::default()
            }),
            NO_KEY_FOR_CANCELLED,
        );
        assert!(before(
            &path,
            |branch| matches!(branch, Branch::UserCancelled { .. }),
            |branch| matches!(
                branch,
                Branch::Minted {
                    mint: Mint::Minted,
                    ..
                }
            ),
        ));
        breaks(
            stops_later(code_without(Broken {
                check_in_unguarded: true,
                ..Broken::default()
            })),
            NO_KEY_FOR_CANCELLED,
        );
    }

    #[test]
    fn a_retried_start_keeps_the_frozen_commit() {
        let path = breaks(
            code_without(Broken {
                retry_reads_head: true,
                ..Broken::default()
            }),
            FROZEN_COMMIT_KEPT,
        );
        let after = last(&path);
        assert!(after.retried);
        assert_eq!(after.recorded, Commit::Moved);
        assert!(branches(&path).contains(&Branch::HandOff(Recorded::Wrote)));
    }

    /// With a second check-in request of the same run, the guard keeps the first grant;
    /// without it, the second commits over it.
    #[test]
    fn the_check_in_guard_refuses_a_second_grant() {
        let two = BuildHandoff {
            requests: 2,
            crashes: 0,
            ..code()
        };
        let checker = check(two);
        println!("two requests: {} states", checker.unique_state_count());
        for property in [
            STARTED_RUN_KEPT,
            NO_GRANT_AFTER_CANCEL,
            ONE_GRANT_PER_RUN,
            NO_SERVER_ON_GITHUB_BUILD,
            SERVERS_REPORT_LANDS,
            FROZEN_COMMIT_KEPT,
            NO_KEY_FOR_CANCELLED,
        ] {
            assert!(checker.discovery(property).is_none(), "{property} breaks");
        }
        let path = breaks(
            BuildHandoff {
                broken: Broken {
                    check_in_unguarded: true,
                    ..Broken::default()
                },
                ..two
            },
            ONE_GRANT_PER_RUN,
        );
        let committed = branches(&path)
            .into_iter()
            .filter(|branch| the_check_in_committed(*branch))
            .count();
        assert_eq!(committed, 2);
    }

    /// Without the done-gate, the start limit cancels a run that checked in while it still
    /// holds the build.
    #[test]
    fn the_start_limit_needs_the_done_gate() {
        let path = breaks(
            code_without(Broken {
                cancel_ignores_done: true,
                ..Broken::default()
            }),
            STARTED_RUN_KEPT,
        );
        assert_eq!(
            last(&path).took,
            Some(Branch::Cancelled(Canceller::StartLimit))
        );
        assert!(last(&path).row.started_on(RUN));
    }

    /// Without its look, the start limit settles by the grant, and the finding comes back.
    #[test]
    fn the_start_limit_needs_its_look() {
        let path = breaks(timed_out(), STARTED_RUN_KEPT);
        assert!(before(
            &path,
            the_limit_read_no_grant,
            the_check_in_committed
        ));
    }

    /// A retried record follows the run it handed the build to. The Servers get that build once
    /// the start limit ends the run Unstarted, and `record` takes their report.
    #[test]
    fn a_retried_start_follows_the_held_run() {
        let path = breaks_where(
            code(),
            "after a retried record, a look passes on the run, and the Servers take the build",
            |path| {
                branches(path).contains(&Branch::Finish {
                    by: Finisher::Walk,
                    look: GithubLook::StartLimit,
                    step: FinishStep::Settled(End::Unstarted(Why::NoRunnerInTime)),
                })
            },
        );
        assert!(path.first().expect("a start state").0.retried);
    }

    /// The first try's hand-off can commit before the retry's own write of the same run.
    /// `github_dispatched` then answers that run held, and the walk follows it.
    #[test]
    fn a_retried_start_follows_a_hand_off_that_committed_first() {
        let path = breaks(
            code(),
            "the first try's hand-off commits first: the retry's write of the same run finds it holding the build, and the walk follows it",
        );
        let taken = branches(&path);
        assert_eq!(
            taken,
            [
                Branch::DelayedHandOff(Recorded::Wrote),
                Branch::HandOff(Recorded::Held),
            ]
        );
        assert_eq!(last(&path).walk, Walk::Open(0));
    }

    /// The run a retried record handed the build to can check in before the start limit's look.
    /// The start limit waits for it, and a later look settles it.
    #[test]
    fn a_retried_start_s_run_that_checked_in_keeps_its_build() {
        let path = breaks(
            code(),
            "after a retried record, the run checked in: the start limit waits for it, and a later look settles it",
        );
        assert!(before(&path, the_check_in_committed, |branch| matches!(
            branch,
            Branch::Finish {
                by: Finisher::Walk,
                look: GithubLook::StartLimit,
                step: FinishStep::Refused(End::Unstarted(Why::NoRunnerInTime)),
            }
        )));
        assert!(!last(&path).limit_took);
    }

    /// A retried record whose write of the run the first try's late hand-off already gave the
    /// build is refused, and that answers `done` without its second read, returns the walk
    /// while that run holds the build: `record` refuses the Servers' report, and the
    /// Deployment lapses Unknown.
    #[test]
    fn a_retried_start_needs_its_second_read() {
        let path = breaks(
            code_without(Broken {
                start_leaves_held_run: true,
                ..Broken::default()
            }),
            SERVERS_REPORT_LANDS,
        );
        let after = last(&path);
        assert!(after.retried);
        assert_eq!(after.took, Some(Branch::ServersReported { ok: false }));
        assert!(after.row.building_on(RUN).is_some());
        assert!(before(
            &path,
            |branch| branch == Branch::DelayedHandOff(Recorded::Wrote),
            |branch| branch == Branch::HandOff(Recorded::Refused),
        ));
    }

    /// `record` refuses the Servers' report on a build a GitHub run holds, and takes it once
    /// GitHub passed the build on. The walk leaves the Servers no such build, so only with the
    /// retried start's broken answer does a Server's report land on the run's build without
    /// the guard.
    #[test]
    fn record_needs_its_github_guard() {
        assert!(
            first_break(
                code_without(Broken {
                    record_ignores_github: true,
                    ..Broken::default()
                }),
                NO_SERVER_ON_GITHUB_BUILD,
                |_| true,
                true,
            )
            .is_none(),
            "the walk leaves the Servers no held build"
        );
        let path = breaks(
            code_without(Broken {
                record_ignores_github: true,
                start_leaves_held_run: true,
                ..Broken::default()
            }),
            NO_SERVER_ON_GITHUB_BUILD,
        );
        let after = last(&path);
        assert_eq!(after.took, Some(Branch::ServersReported { ok: true }));
        assert!(
            after.row.building_on(RUN).is_some(),
            "the run still holds it"
        );

        let mut state = code()
            .init_states()
            .into_iter()
            .find(|state| !state.retried)
            .expect("the first try's start state");
        let held = state.row;
        code().servers(&mut state);
        assert_eq!(state.took, Some(Branch::ServersReported { ok: false }));
        assert_eq!(state.row, held, "a held build is left as it was");
        let mut state = State {
            row: Row {
                status: Status::Pending,
                github: None,
                skipped: true,
            },
            servers: Servers::Idle,
            ..state
        };
        code().servers(&mut state);
        assert_eq!(state.took, Some(Branch::ServersReported { ok: true }));
        assert_eq!(state.row.status, Status::Building);
        assert!(!state.server_on_github);
    }
}
