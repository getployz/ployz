---
name: verify-build-handoff
description: Model-check a Git build handed to a GitHub Actions run, between Cloud's walk following the run (github-open, github-wait and github-check steps, checkStoreGithubBuild's start limit, budget and ended looks and the cancels their settles owe, github_finish, github_stop) and the runner's check-in, Build Steps reports and push, with the Deployment runner's report, against a user cancelling the Deployment, GitHub ending the run, an unreachable or refusing grant Machine, a lost grant, and Inngest running a step again, with the Stateright model in core/crates/ployz-verify/src/build_handoff.rs. Use when a change touches dashboard/src/modules/config-store/store-github-builds.server.ts (recordStoreGithubBuild, checkStoreGithubBuild, storeGithubBuildOpen, checkInStoreGithubBuild, grantRuleBuild, recordStoreGithubBuildSteps, cancelStoreGithubBuilds, cancelDeploymentOwedRuns), walkGithub or startGithubBuilds, core/crates/ployz-client/src/sdk/github_build.rs (github_check_in, mint, github_rule_grant, github_report, github_finish, inspect_grant, grant_read), core/crates/ployz-decide/src/github_build.rs (first, after_read, github_end_holds, github_check_in_holds), core/crates/ployz-store/src/build/github.rs (github_dispatched, github_settle, github_check_in, github_report, github_end, github_stop, end_github_builds) or record in core/crates/ployz-store/src/build/mod.rs.
covers:
  - core/crates/ployz-client/src/sdk/github_build.rs
  - core/crates/ployz-client/src/sdk/store_call.rs
  - core/crates/ployz-client/src/sdk/store_runner.rs
  - core/crates/ployz-decide/src/github_build.rs
  - core/crates/ployz-store/src/build/github.rs
  - core/crates/ployz-store/src/build/mod.rs
  - core/crates/ployz-store/src/deployment/lifecycle.rs
  - core/crates/ployz-store/src/deployment/record.rs
  - core/crates/ployzd-core/src/management/build_grant.rs
  - dashboard/src/modules/config-store/config-store.server.ts
  - dashboard/src/modules/config-store/store-deployment.inngest.ts
  - dashboard/src/modules/config-store/store-deployment.server.ts
  - dashboard/src/modules/config-store/store-github-builds.server.ts
  - dashboard/src/modules/inngest/outbox.server.ts
  - dashboard/src/routes/api/github/-webhook.handler.ts
sync: 968b807846e9ff3cc14904f469b2e24c833a8c40
---

> Cloud's walk this model follows (`run-store-deployment` and the Store GitHub builds it drove) was removed with the Cloud Config Store in #5479. The Cloud side below documents that walk as it was; the Store's build rows and the runner's check-in it guards remain in core.

# Verify the GitHub build hand-off

The model in `core/crates/ployz-verify/src/build_handoff.rs` explores every interleaving of the processes that read and write one Git build's `config_build` row while a GitHub Actions run holds it. Code is cited by symbol. A bare `name` with no file is in `dashboard/src/modules/config-store/store-github-builds.server.ts`; `sdk::name` is in `core/crates/ployz-client/src/sdk/github_build.rs`; `store::name` is in `core/crates/ployz-store/src/build/github.rs`; `decide::name` is in `core/crates/ployz-decide/src/github_build.rs`.

## What the model copies

**The actors.** Each is its own process, so one can step between any two of another's Store calls.
- **Cloud's walk.** Cloud's worker runs the Inngest function `run-store-deployment` (`createRunStoreDeployment` in `dashboard/src/modules/config-store/store-deployment.inngest.ts`). Its `walkGithub` runs, per look, a `github-open` step (`storeGithubBuildOpen`), a `github-wait` (`step.waitForEvent`), and a `github-check` step that runs `checkStoreGithubBuild`. That step's `finish` calls `store.githubFinish` through the native SDK (`ConfigStore::github_finish`, `core/crates/ployz-sdk/src/config_store.rs`) in the worker's own process, so `sdk::github_finish`, `sdk::settle` and `sdk::inspect_grant` run there too, and `inspect_grant` dials the grant's Machine from there.
- **The runner.** A GitHub Actions job. Its check-in and its Build Steps reports are HTTP requests Cloud web serves (`checkInStoreGithubBuild`, `recordStoreGithubBuildSteps`). Each calls the Store through the native SDK in Cloud web's process, which runs `sdk::github_check_in` or `sdk::github_report`. After a final report the handler runs its own `githubFinish("ended")`, reads `githubRunOpen`, and sends the run's event once the run holds no other build still open. A dispatched run holds one build, which after its final report is ended or holds a `Reported` hold, so `github_run_open` reads it closed and the event always goes; the model's job sends it unconditionally. The job's own code is the `getployz/build` Action, outside this repo: its `prepare.sh` checks in and fails on a refused check-in, and only its `build.sh`, which runs after a check-in that succeeded, sends Build Steps and the final report.
  - A rule build's job, on the run its push started, checks in through other requests: `checkInRuleBuild` (`checkInRuleBuilds`, which closes the run's cohort and moves each build it holds to an `Accepted` hold) and `grantRuleBuild`, whose `heldGithubBuild` and `sdk::github_rule_grant` take the same steps as `github_check_in`: `rule_build`'s read of a building row with no grant (it also refuses a rule that ended, with no write), the mint, and `store::github_check_in`. Before the mint, `rule_grant_session` picks the Machine: it may dial and Inspect one Machine, then walk to another, but it reads no Store row and sends no mint, so the one mint after it is still the model's mint, and a pick that finds no Machine is `Fails`. A leaving Machine refuses the mint before it registers a grant, and an answered refusal marked as a departure makes `mint_off_departing` pick and mint once more without that Machine; any other refusal, or a lost reply, ends there. The model's check-in stands for both, with the mint answering `Minted`, `Fails` or, once, `Departing`, which leads to `CheckIn::MovingOn` and its one more mint. The `Accepted` hold is not in this model (A rule build, under Bounds and blind spots).
- **A user** cancelling the Deployment. Cloud web commits the Store's `cancel` (`ployz_store::deployment::lifecycle::cancel`), which in the same locked write ends the Deployment's GitHub builds (`store::end_github_builds`: a build a run holds fails "cancelled", and a run Cloud dispatched is owed a cancel). `afterWrite` (`dashboard/src/modules/config-store/config-store.server.ts`) then cancels what that write owed (`cancelDeploymentOwedRuns`).
- **GitHub.** It ends the run once its job exits, or after Cloud's cancel (`cancelRun`, `cancelGithubRun` in `dashboard/src/modules/github/github-build.server.ts`), and sends the `workflow_run` webhook, which sends the run's event (`handleGithubWebhookRequest` in `dashboard/src/routes/api/github/-webhook.handler.ts`).
- **The Deployment runner** on the Deployment's Servers. Its `run-deployment` step runs once every walk returned (`createRunStoreDeployment`), and reports the builds it runs through `ployz_store::deployment::record::record`, which calls `record` in `core/crates/ployz-store/src/build/mod.rs`.
- **The grant's Machine.** It admits one push on a Build Grant: once a tagged manifest is stored, the grant admits no other (`BuildGrants::admit` in `core/crates/ployzd-core/src/management/build_grant.rs`). It keeps the grant in memory until `GRANT_LIFETIME` passes, the daemon stops, or, for a Full caller's grant, a key change ends it (`Tie`, the module doc), and `BuildGrants::inspect` reads the push until it is dropped. The model lets it lose the grant the row records, once, at any step while the build is on GitHub (`Who::Machine`). After that it admits no push, and `inspect` answers NotFound whatever was pushed, which `sdk::grant_read` reads as `Pushed(None)`. A grant a key change ended admits no push but `inspect` reads it until the next mint drops it: before a push that is the model's lost grant, and after a push it reads as one not lost, so it adds no state.
- **The Store,** Postgres. Each write is one transaction that first takes the Deployment's Environment row lock (`ployz_store::deployment::locked`; `ployz_store::scope::lock_all`) and then reads the build. Writers run read committed and readers in one snapshot (`ployz_store::storage::pg::begin`), so a write sees every write committed before it took the lock, and a read sees one state. Each model write and each model read is one atomic step.

**Every writer of the row's GitHub fields** (`status`, `github`, `github_skipped`, and `message`), and what the model does with it:
- `store::github_dispatched`, from `recordStoreGithubBuild`'s `recordRun`, which `startGithubBuilds` (`store-deployment.inngest.ts`) runs after asking GitHub for each build and before asking for the next. Before it asks GitHub, the start reserves the build (`store::github_ask`, `reserveGithubAsk`): a locked write that commits only while no run holds the build and no other try reserved it, so a replay that finds the reservation passes the build on instead of asking again, and that pass-on waits for a record still committing. `github_dispatched` answers `Held` when the same run already holds the build, writes the run onto a waiting build of a Deployment that takes GitHub runs, and otherwise refuses, owing a dispatched run its cancel in that write (`Owed`); `recordRun` then cancels it, and `recordStoreGithubBuild` reads the build again (`heldRun`) and follows whatever run holds it. A record the step's first try couldn't make gets a step of its own (`github-record-round-N`), retried from the first step's memo. Modeled (`BuildHandoff::start`, `hand_off`, `Recorded`). The model starts from two states (`init_states`). On the first, `githubDispatched` committed and answered, and the walk's first look is next. On the other, the start's call timed out, so its record runs in a step of its own, which never asks GitHub again and keeps the run. The timed-out call keeps running (`ployz_client::sdk::store_call::bounded`), and nothing bounds when its commit lands, so its write (`Who::Delayed`) commits, finds the run holding the build, or is refused at any step after. The record step's steps are `Walk::Start`: its own `githubDispatched` of the same run, and `heldRun`'s read after a refusal. `State::retried` marks it. Both writes hand the build to the one `RUN`, so the walk follows it whichever commits first. The checker explores the first state first, so a story starts there wherever both reach a state. A rule build follows the run its push started (`followPushRun`) instead of dispatching one, and its record is the same write of that run (A rule build, under Bounds and blind spots).
- `github_start`'s reuse, skip and refusal ends (`sdk::github_start`, including a pick's `reuses_only` refusal) and `githubSkip` (`store::github_pass_on`). Each is `github_end` with no run, which commits only for a waiting build GitHub never passed on (`decide::github_end_holds`, `Target::BeforeGithub`). A first try's skip or end runs before dispatch: left out. A retry's skip or end refused since its read goes to the same second read as its refused hand-off (`prepareStoreGithubBuild`'s `refused`), so the model's refused hand-off stands for it. A retry's skip or end that commits is left out: the walk returns with the build passed on or reused, and the first try's late hand-off is refused.
- `store::github_check_in`, from the runner's check-in. It refuses unless the run holds the build for the attempt that owns the Deployment (`held_by_owner`) and `decide::github_check_in_holds` passes. Modeled: `BuildHandoff::check_in`'s `Committing` arm.
- `github_end` with `Unstarted`, from the check-in itself through `store::github_run_end`: the old-mint skip (`Ok(None)` from `mint`), and an enforcing Machine's refusal of the mint, which ends the build with the Machine's sentence and ignores whether that end was refused. Cloud mints a build it dispatched with no rule as an Operator, which an enforcing Machine refuses (`mint_build_grant` in `core/crates/ployzd-api/src/machine_api/local.rs`). Modeled: `check_in`'s `Unstarted` arm, with `Why::OldMint` or, after `Mint::Enforced`, `Why::Refused`.
- `store::github_report`. Modeled for a final report after the check-in (the job's `Reporting` arm). A batch without an end changes only `received` and the log, which nothing that decides the hand-off reads. A final Failed or out-of-time report from a run that holds the build without a grant fails it ("The runner stopped this build before it started"); no dispatched run sends one, since the Action reports only after its check-in, so it is left out (A rule build covers the runner that does). An out-of-time final report (`RunEnd::OutOfTime`) settles as Failed "the run ran out of time" where Failed settles as Failed "a build step failed" (`decide::after_read`), and the Action never sends one: left out.
- `github_end` from `sdk::github_finish`'s `settle`, which calls `store::github_settle`: from the walk's looks (`finish("budget")`, `finish("start_limit")`, `finish("ended")`) and from the report handler. For the budget and the start limit the settle owes a dispatched run its cancel in its own write (`owe` in `github_finish`, `GithubSettled.owed`), and `finish` cancels the run only then (`cancelOwed`). Modeled: `BuildHandoff::finish`, run by the walk and by the job, and `Finished::Ended { owed }`.
- `github_end` Failed "cancelled" from `store::end_github_builds`, in two writes: `store::github_stop`, which `cancelStoreGithubBuilds` calls with the stopper's attempt, from the walk's look once the Deployment is out of flight, from the walk's `github-stop` step once it failed the Deployment, and from a stop; and a user's `cancel`, in its own write. `github_stop` checks in one locked write that the stopper's attempt still owns the Deployment and that the Deployment, as committed, takes no more GitHub runs. It then ends that attempt's builds, ends a reservation GitHub never answered as Skipped, and returns every run the Deployment still owes, which `cancelOwed` cancels. Modeled: `At::Stopping` and `At::StopCancel` for the walk, `User::Idle` and `User::Cancelling` for the user's cancel. The walk's cancel also covers a run the user's cancel owed and has not cancelled yet (`User::Cancelling`).
- **Attempts are numbered.** Each worker attempt calls `store::github_begin` (`githubBegin`, the `begin` step after `record-run`) before it prepares any build. In one locked write the Store gives it the next number in `config_github_attempt`, passes on every GitHub build of an older attempt (a held build ends Skipped "A newer run of this Deployment took it over" and its run is owed a cancel; a reservation GitHub never answered ends Skipped), and makes it the owner. An outranked attempt's `begin` is refused, and its function returns `{ outranked }`. Every write that changes a build carries `(attempt, run_id)` and is checked inside its locked write: `github_ask`, `github_dispatched`, `github_pass_on`, `github_settle`, `github_run_end`, `github_check_in`, `github_report` and `github_stop`. The model has one attempt, which owns the Deployment throughout.
- **Cancels are debts.** `config_github_cancel` holds each owed run, keyed by run ID. It has no foreign key, so it outlives its Deployment and Environment. `store::github_cancel_confirmed` deletes the debt once GitHub confirms. Cloud cancels only owed runs, through `cancelOwed`: the budget's and start limit's settles owe the run in the settle's write, a refused record owes its run, a stop and a user's cancel owe each run they end, and an installation's loss only wakes the walk, whose stop owes the runs. The minute cron cancels whatever is still owed (`cancelOwedGithubRuns`, `store::github_owed`). The model has no sweep: a debt whose cancel step never ran (a crash after a settle, a late record refused after its caller gave up) is cancelled later or never, and the job's `Quit` and GitHub's end reach the same rows either way, so only the `cancel sent` flag differs.
- `record` (`core/crates/ployz-store/src/build/mod.rs`), from the runner's `run-deployment` step. Modeled: `BuildHandoff::servers`, run by `Who::Servers`. It refuses a build a GitHub run holds or ended. In Cloud the step runs only after every walk returned, and the function runs one at a time per Environment (`concurrency` in `createRunStoreDeployment`). The model lets the runner report once, after the walk returned (`Walk::Done`), while the build is pending or building.
- `build::settle`, from the Deployment's `save` once the Deployment is out of flight and shows an end. Left out: it writes only a `building` row the Servers hold, with no GitHub hold.
- `stopStoreDeploymentRun`'s `cancelStoreGithubBuilds` (`dashboard/src/modules/config-store/store-deployment.server.ts`), from the function's `onFailure` and `cancel-store-deployment`, and from `stop-store-deployment` (`dashboard/src/modules/config-store/store-deployment-stop.inngest.ts`). Left out: it runs once the function failed or was cancelled, after the walk stopped. The model's walk ends `GaveUp` there.

**Every reader that decides from those fields:** `storeGithubBuildOpen`; `checkStoreGithubBuild`'s `heldGithubBuild`; `sdk::github_finish`'s re-read (`github_build`); `github_stop`'s and `cancel`'s read under the lock; the check-in's `heldGithubBuild` and `github_authorize` with the SDK's pre-check (`build.status != Building || build.grant.is_some()` in `sdk::github_check_in`); `heldRun`; and `planStoreGithubBuilds`, which runs before dispatch and is left out.

**What each step sees, and who can change it between steps.**
- `checkStoreGithubBuild`'s `heldGithubBuild` and its Deployment read (`store.read`) are separate reads, so a check-in, a report, a cancel or a user's cancel can land between them, and after the Deployment read. The model takes the Deployment read, `installationRefusal` and the clock's budget compare as one step (`At::Deployment`): `installationRefusal` and the clock read nothing the model holds.
- `runEnded` is its own step: GitHub can end the run before it or after it.
- `dialedStore` reads Cloud's connections, which the model does not hold, so it adds no step. `github_finish`'s re-read, `inspect_grant` and the settle are three steps.
- The finding's window runs from `checkStoreGithubBuild`'s `heldGithubBuild` to `github_finish`'s re-read. Inside it run the Deployment read, `installationRefusal` and `runEnded`. The model has no clock, so it says nothing about how long the window is.
- The check-in's `heldGithubBuild` and its pre-check are one step. A build `heldGithubBuild` reads as passed on has `github_skipped` set, and `github_dispatched` refuses such a build, so no write between the two reads makes the second pass where the first failed. Then the mint and `store::github_check_in` are a step each. `github_input` reads only the build's input.
- `sdk::github_report`'s `github_authorize` and `github_report` run in one `store_call` closure as two transactions. The model takes them as one step: of `github_authorize`'s refusals, only a build with no `github` can follow from a write (the claims are the run's own), and `github_report` refuses that build too.
- `cancelStoreGithubBuilds` is two steps: `github_stop`'s write, then `cancelOwed`. A user's cancel is two steps: `cancel`'s write, then `cancelDeploymentOwedRuns`.

**Inngest runs a step at least once.** The function has `retries: STORE_DEPLOYMENT_RETRIES` (2), per step. A `github-check` step can die after an effect landed, or fail when a Store call times out after its work committed (`bounded`); Inngest then runs it again from `heldGithubBuild` with the same `seen`. The model offers that crash (`Pick::Crash`) inside any `github-check` step, once per run by default. A settle `github_end` refuses that is not Unstarted fails the step too, since `settle` returns the conflict and `storeTry` fails with it. After two re-runs the function fails (`Walk::GaveUp`).
- A re-run of the start limit's step reopens the finding's window: its `heldGithubBuild` read comes after the crash. The model offers the crash at every statement after that read, so it explores a re-run's window as it does the first (row "a github-check step dies after an effect landed, and Inngest runs it again").
- Once a start limit's settle committed, a re-run's read finds the build passed on and returns done, so the run is cancelled only if the first run's `cancelOwed` landed, or by the sweep. That run cannot check in afterwards: its pre-check finds the build passed on. The row "a re-run of a github-check step finds the build no longer building" reaches it.
- A re-run of `github-open` repeats a read, the same as running it later. A wait is not re-run.
- A re-run of the record step after the start's `githubDispatched` timed out runs while that write may still commit. It writes the same run again; GitHub is never asked again. Whichever write commits first, `github_dispatched` answers the other `Held`, and the walk follows the run. Both can be refused: the run already ended (its old-mint skip, or a user's cancel) or the Deployment is no longer in flight. The refusal owes the run its cancel, which `recordRun` makes, `heldRun` finds no run holding the build, and the step answers `done`, as the walk would for that run. The run can check in before the start limit's look, and the start limit waits for it and a later look settles it, or never, and a look passes it on. The rows "after a retried record, …", "the first try's hand-off commits first: …" and "the first try's late hand-off …" reach each. A re-run of a start step whose answer Inngest lost reads each build first, and the step recorded each build before asking for the next, so it follows every run it asked for: the first state.

## The findings

Three findings, each fixed in the code. Each has a `Broken` flag that puts it back, and its tests keep the path it took.

**The start limit settled by the grant.** Before `GithubLook`, the start limit's look read the build with `build.grant === null` and, with the Deployment queued and the run running, called `finish(true)`: the `timed_out` the budget passed too. Inside that window the runner's check-in could commit: its pre-check passes, the Machine mints a grant, and `store::github_check_in` records the grant and its time. `github_finish(timed_out=true)` re-read the build and found the grant. `inspect_grant` read nothing pushed (a fresh grant, `Pushed(None)`), so the end was the budget's Skipped "the run ran out of time" (`decide::after_read`). `github_end` accepts that from the run that holds the build: the Unstarted grant guard (`decide::github_end_holds`) applies only to Unstarted. The build went back to pending with `github_skipped` set, `finish` answered done, and Cloud cancelled the run, which already held its Build Grant and build secrets. With the grant's Machine unreachable, the budget's Failed "your Machine couldn't be reached to confirm the push" failed the build instead. `start_limit_reads_the_grant` puts this back, and the tests' `timed_out()` sets it.

`checkStoreGithubBuild`'s doc allowed the cancel: "GitHub keeps one that started", where it now reads "GitHub keeps one whose check-in committed". The Build Order rule says a build moves to the next Builder "only when the current one does not start the build in time", and that on GitHub Actions running out of time is the 2-hour budget (`docs/user/builds/overview.md`; `GITHUB_RUN_BUDGET_MS`, counted from `checked_in_at`). The start limit wrote that budget's message for a run that checked in after the start limit ran out (`START_WITHIN_MINUTES`; `startLimitWait`), with its budget just begun. And the code answered "in time" two ways. A check-in that commits one step later, after `github_finish`'s re-read and before its settle, was already kept: the Unstarted settle is refused, and `github_finish` answers Waiting. So whether the start limit kept a run that checked in turned on which side of the re-read its check-in committed. The property and the code read "in time" as that Waiting does: a run started in time when its check-in committed before the start limit settled. That is this model's reading of the rule, not the rule's words.

The build itself went on: Skipped put it back to pending, and `startLimit` needs a next Builder, the Servers, which the runner's `run-deployment` step builds on (`targets`, used by `core/crates/ployz-client/src/sdk/store_runner.rs`). What was lost is the GitHub run that already started.

**A Server could report on a build a GitHub run holds.** `record` checked no holder, so a runner's report on a build a GitHub run held or ended wrote its status, message and Server over the run's. It now refuses one, and the Store reads a `building` row as held by the run or by the Servers, never both (`Stage` and `By` in `core/crates/ployz-store/src/build/mod.rs`). `record_ignores_github` drops the guard.

**A retried start left the Servers a build its run held.** When `github-start`'s first try timed out on `githubDispatched`, Cloud once cancelled its run, and Inngest ran the step again. The re-run dispatched a second run, which `github_dispatched` refused once the first try's write had committed. Cloud cancelled that run too and answered `done`, so `walkGithub` returned while the first run still held the build, and `run-deployment` sent the building source to the Servers. With `record`'s guard, `record` refuses their first Building report. The runner stops, Cloud reads the conflict as nothing to run (`runStoreDeployment` in `dashboard/src/modules/config-store/store-deployment.server.ts`), and the Deployment lapses Unknown once its runner lease runs out. Since the record moved to a step of its own, a retry no longer dispatches a run at all: it writes the run the first try asked for, `github_dispatched` answers `Held` when that run already holds the build, and after a refused write `recordStoreGithubBuild` reads the build again and follows the run that holds it. `start_leaves_held_run` drops both: `github_dispatched` refuses the run that already holds the build, and the step answers `done` without the second read.

**The properties.** `STARTED_RUN_KEPT`, an `always`: "the start limit never ends a run whose check-in committed, nor cancels one while it holds the build". `State::limit_took` is set when the walk's start-limit `github_end` commits on a run whose grant is recorded, any end, or when its cancel lands while the run still holds the build with its grant. The cancel clause covers only a run that still holds the build. Once another actor ended the hold, that actor's end decided the run, not the start limit. The model has one run, so the flag watches every run whose check-in committed.

`NO_SERVER_ON_GITHUB_BUILD`, an `always`: "no Server's report lands on a build a GitHub run holds". `State::server_on_github` is set when `record` takes the Servers' report on a row whose `github` is set.

`SERVERS_REPORT_LANDS`, an `always`: "record never refuses the Servers' report on a build the walk left them". `State::servers_refused` is set when `record` refuses it, which stops the runner.

`NO_GRANT_AFTER_CANCEL`, `ONE_GRANT_PER_RUN`, `FROZEN_COMMIT_KEPT` and `NO_KEY_FOR_CANCELLED` are the check-in guard's and the frozen commit's (The code's guards).

## Run it

```
cd core && cargo nextest run --config 'profile.dev.package.ployz-core.opt-level=3' --config 'profile.dev.package.ployz-model.opt-level=3' --config 'profile.dev.package.ployz-authority.opt-level=3' -p ployz-verify --all-features --locked --test-threads 4 -E 'test(/^build_handoff::/)' --no-capture
```

Expected: the summary line ends with `21 tests run: 21 passed`. `the_code_keeps_a_started_run` prints `the code: 586908 states`, `timed_out_breaks_only_the_finding` prints `timed out: 622219 states`, `a_deployment_whose_builds_stop_later_keeps_every_promise` prints `stops later: 835843 states`, and `the_check_in_guard_refuses_a_second_grant` prints `two requests: 2356292 states`. Each story prints under its test's name. A warm run took 37 s of nextest time at `--test-threads 4`, on a shared machine; the slowest test, `the_check_in_guard_refuses_a_second_grant`, took about 21 s. The nightly `models` job runs it (`.github/workflows/main.yml`).

Read the tests in three groups.
- **The finding, with the start limit settling by the grant** (`timed_out()`, which sets `start_limit_reads_the_grant`).
  - `timed_out_passes_on_a_run_that_checked_in` replays the finding's twelve actions with `follow`, through the cancel, and asserts the start limit read no grant before the check-in committed, the Skipped settle, the pending row and the cancel. It then asks the checker for its first broken path (`breaks`) and asserts the same race ends it.
  - `timed_out_fails_a_run_that_checked_in_when_its_machine_is_unreachable` keeps to broken paths whose last step is the Failed "unreachable" settle.
  - `timed_out_breaks_only_the_finding` expects `STARTED_RUN_KEPT` to break, `NO_GRANT_AFTER_CANCEL`, `ONE_GRANT_PER_RUN`, `NO_SERVER_ON_GITHUB_BUILD`, `SERVERS_REPORT_LANDS`, `FROZEN_COMMIT_KEPT` and `NO_KEY_FOR_CANCELLED` to hold, and every `COVERAGE` row to be reached.
  - `timed_out_needs_the_unstarted_guard` also sets `unstarted_ignores_grant`, and keeps to broken paths whose last step is an Unstarted settle: `github_finish`'s re-read found no grant, and a check-in committed after it.
- **The code.**
  - `the_code_keeps_a_started_run` runs `code()` with `assert_properties`: every `always` holds, and every row that `on` keeps for `code()` is reached.
  - `a_deployment_whose_builds_stop_later_keeps_every_promise` runs the code with `stop_later` (the user's step stands for a Deployment that leaves flight in one write and has its builds stopped in a later one, as `github-failed` then `github-stop` do): every `always` holds, and it reaches the three `stop_later` rows (the walk's and the later `github_stop` finding a held build, and a check-in whose pre-check passed before the Deployment left flight refused by the Store's guard) and "the user's cancelStoreGithubBuilds cancels the run".
  - `the_start_limit_waits_for_the_finding_s_run` replays the finding's schedule on the code: the start limit's Unstarted is refused, `github_finish` answers Waiting, Cloud does not cancel, and the walk opens its next look.
  - `a_later_look_ends_the_run_the_start_limit_waited_for` asks for the first path to each of the rows "after the start limit waited for a run that checked in, an Ended look settles it" and "… the budget settles it".
  - `a_retried_start_follows_the_held_run` asks for the first path, from the retried record, on which the start limit ends the run Unstarted and the Servers' report lands.
  - `a_retried_start_follows_a_hand_off_that_committed_first` asks for the first path on which the first try's write commits and the retry's write of the same run is answered `Held`.
  - `a_retried_start_s_run_that_checked_in_keeps_its_build` asks for the first path on which the run of a retried record checks in before the start limit's look: the start limit's Unstarted is refused, and a later look settles the run.
  - `the_start_limit_on_each_edge_state` runs the start limit's `github_finish` on each state its re-read can find: no grant (settles Unstarted, owing the run its cancel), a grant without an end and a grant with its end reported (Waiting, row unchanged), passed on, built and failed (each returned, owing nothing, row unchanged). For another run's build, it runs `github_end`'s Unstarted for `RUN` on a row run 1 holds: it is refused and the row is unchanged. `github_finish` refuses a build another run holds before it decides (`build.run.run_id != run_id`), so only `github_end` is ever given a run that may not hold the build.
- **The code's guards.** Each sets one flag on `code_without(..)` (The code's guards): `the_start_limit_needs_its_look`, `the_start_limit_needs_the_unstarted_guard`, `the_start_limit_needs_the_done_gate`, `the_check_in_guard_refuses_a_cancelled_deployment`, `the_check_in_guard_refuses_a_second_grant`, `a_retried_start_needs_its_second_read`, `record_needs_its_github_guard`, `a_retried_start_keeps_the_frozen_commit` and `a_cancelled_deployment_s_check_in_gets_no_key`. The second check-in test runs two check-in requests of one run, first with the guard (every `always` holds), then without it. The cancelled-Deployment check-in tests first show that a user's cancel alone needs no guard (it ends the build in its own write), then break under `stop_later`. `a_retried_start_needs_its_second_read` keeps to the path on which the first try's write commits before the retry's. The walk leaves the Servers no build a run holds, so `record_needs_its_github_guard` first checks that `record_ignores_github` alone breaks nothing, then sets `start_leaves_held_run` too. It also runs `record` with its guard on the start state, where the run holds the build (refused, row unchanged), and on a build GitHub passed on (taken, Building).

## The code's guards

`github_finish` takes the look that calls it (`decide::GithubLook`), and the start limit issues only Unstarted, whatever the re-read found (`decide::first`; `sdk::github_finish`'s `waits`).

```text
github_finish("start_limit")   re-read the build; passed on or not building: return it, owing nothing;
                               else settle GithubEnd::Unstarted "no runner started the build in time",
                               whatever the grant, owing the run its cancel. github_end's grant guard
                               refuses it once a check-in committed, and github_finish answers Waiting
github_finish("budget")        as timed_out=true did, owing the run its cancel: an unreachable Machine
                               fails the build, and nothing pushed is Skipped "the run ran out of time"
github_finish("ended")         as timed_out=false did, owing nothing: an unreachable Machine answers Waiting
```

Cloud's walk keeps its control flow (`checkStoreGithubBuild`'s `finish`): on Waiting it returns waiting, and on an end it cancels the run only when the settle owed it (`finished?.ended.owed`), so a run the start limit waited for is not cancelled, and the walk opens its next look with `GITHUB_CHECK_INTERVAL` (`startLimitWait`). That look ends the run through the Ended look once the run reports or completes, or through the budget.

| Guard | What it keeps | Flag | Test, and the `always` property that breaks without it |
|---|---|---|---|
| The start limit issues only Unstarted (`decide::first`) | A run whose check-in committed inside the window: the start limit's end is refused, not settled | `start_limit_reads_the_grant` | `the_start_limit_needs_its_look`, `STARTED_RUN_KEPT` |
| The Unstarted grant guard (`decide::github_end_holds`) | The same run: without it the start limit's Unstarted passes the run on | `unstarted_ignores_grant` | `the_start_limit_needs_the_unstarted_guard`, `STARTED_RUN_KEPT`; with `start_limit_reads_the_grant`, `timed_out_needs_the_unstarted_guard` |
| The waiting return and the owed gate on Cloud's cancel (`checkStoreGithubBuild`'s `finish`) | The same run: on Waiting, and on an end the Store owed nothing for, Cloud does not cancel it | `cancel_ignores_done` | `the_start_limit_needs_the_done_gate`, `STARTED_RUN_KEPT` |
| The check-in's guard (`decide::github_check_in_holds`, called by `store::github_check_in`) | No check-in for a Deployment out of flight whose builds stop later, and no second grant over the first | `check_in_unguarded` | `the_check_in_guard_refuses_a_cancelled_deployment`, `NO_GRANT_AFTER_CANCEL`, with `stop_later`; `the_check_in_guard_refuses_a_second_grant`, `ONE_GRANT_PER_RUN`, with two requests |
| `github_dispatched` answers `Held` for the run that holds the build, and after a refused write the record reads the build again and follows the run that holds it (`recordStoreGithubBuild`) | The walk returns only once no run holds the build, so the Servers' report lands | `start_leaves_held_run` | `a_retried_start_needs_its_second_read`, `SERVERS_REPORT_LANDS` |
| `record`'s GitHub guard (`core/crates/ployz-store/src/build/mod.rs`) | No Server's report on a build a GitHub run holds or ended | `record_ignores_github` | `record_needs_its_github_guard`, `NO_SERVER_ON_GITHUB_BUILD`, with `start_leaves_held_run` |
| Every write of the build records the commit the Deployment froze, the one its run was dispatched with as `inputs.commit` | A retried `github-start` never swaps the commit: the check-in's grant and the Servers' build name the one the builder checks out | `retry_reads_head` | `a_retried_start_keeps_the_frozen_commit`, `FROZEN_COMMIT_KEPT` |
| The SDK returns the grant's key only after `store::github_check_in` committed (`checked_in?` before the key in `sdk::github_check_in`) | A check-in for a cancelled Deployment gets no grant: a Selected grant's Machine checks name no Deployment, so this is the only gate | `key_before_commit` | `a_cancelled_deployment_s_check_in_gets_no_key`, `NO_KEY_FOR_CANCELLED`; `check_in_unguarded` with `stop_later` breaks it too |

What the code keeps, and what it leaves:
- **A run that checked in and never reports waits for GitHub or the budget.** The next look's `finish("ended")` waits until `runEnded` says it completed, or the budget ends it. The rows "after the start limit waited for a run that checked in, an Ended look settles it", "… the budget settles it" and "… the report's own github_finish settles it" reach each end on the code and under `timed_out()`.
- **The start limit no longer cancels a run another actor already ended.** When the run's own report and `github_finish` settled it, or a stop failed it, inside the window, the start limit's re-read returns it owing nothing, and Cloud does not cancel it: the run has already sent its final report, or the stop owed and cancels it.
- **One unreachable read still fails a build under the budget** (`decide::after_read`). That is the budget's choice, not the start limit's.

## Read a counterexample

A story prints when a test finds its path, under `--no-capture`: `breaks` and `breaks_where` print the path they find, under the test name, the property and the model's flags, and `follow` prints the schedule it replays, with "a schedule" in place of the property. A story is numbered and cut at the first state in BFS order that breaks the property (for a `sometimes`, the first that reaches it), so its last row is that state. `breaks` keeps that first path with a single-thread visitor and stops at the first discovery. `breaks_where` keeps the first path that also passes a filter on the path, and explores the whole model. One thread keeps the path the same from run to run.

Some tests print a story before they fail, and some print none. To print the story for a failing property, keep the edit that turned the test red, add a scratch test to the `tests` module naming the model and property that broke, and run it alone:

```rust
#[test]
fn scratch() {
    breaks(code(), STARTED_RUN_KEPT);
}
```

```
cd core && cargo nextest run -p ployz-verify build_handoff::tests::scratch --no-capture
```

`reads_as` writes each row's words. A model edit that changes what a step does needs its `reads_as` arm changed with it, or the story describes the old step. A row nothing reaches has no story: the checker found no state for it.

These are rows 3 to 11 of `timed_out_passes_on_a_run_that_checked_in`'s second story, the checker's first broken path under `start_limit_reads_the_grant`:

```
 3. Cloud walk: github-check-0: heldGithubBuild reads it building, with build.grant === null (`store-github-builds.server.ts::checkStoreGithubBuild`)
    row: building, github run 0, no grant | Deployment: Queued | run: running | walk: Checking { check: 0, seen: Seen { woken: false, start_limit: true }, attempt: 0, at: Deployment { grant: false, ended: false } } | job: Queued
 4. Cloud walk: github-check: the Deployment is queued (`store-github-builds.server.ts::checkStoreGithubBuild`), and the installation is usable; runEnded is next
    row: building, github run 0, no grant | Deployment: Queued | run: running | walk: Checking { check: 0, seen: Seen { woken: false, start_limit: true }, attempt: 0, at: AskingGithub { grant: false } } | job: Queued
 5. Cloud walk: github-check: runEnded says the run is still running; at the start limit it calls finish("start_limit") (`store-github-builds.server.ts::checkStoreGithubBuild`)
    row: building, github run 0, no grant | Deployment: Queued | run: running | walk: Checking { check: 0, seen: Seen { woken: false, start_limit: true }, attempt: 0, at: Finishing { look: StartLimit, at: Read } } | job: Queued
 6. Runner: check-in: heldGithubBuild and github_authorize read it building with no grant, so the pre-check passes (`store-github-builds.server.ts::checkInStoreGithubBuild`, `ployz_client::sdk::github_build::github_check_in`)
    row: building, github run 0, no grant | Deployment: Queued | run: running | walk: Checking { check: 0, seen: Seen { woken: false, start_limit: true }, attempt: 0, at: Finishing { look: StartLimit, at: Read } } | job: CheckingIn(Minting)
 7. Runner: check-in: the Machine mints a Build Grant (`ployz_client::sdk::github_build::github_check_in`)
    row: building, github run 0, no grant | Deployment: Queued | run: running | walk: Checking { check: 0, seen: Seen { woken: false, start_limit: true }, attempt: 0, at: Finishing { look: StartLimit, at: Read } } | job: CheckingIn(Committing)
 8. Runner: check-in: the Store's github_check_in finds the run holding the build, in flight with no grant, and sets the grant and checked_in_at (`ployz_store::build::github_check_in`); the runner gets its grant and build secrets (`ployz_client::sdk::github_build::github_check_in`)
    row: building, github run 0, grant | Deployment: Queued | run: running | walk: Checking { check: 0, seen: Seen { woken: false, start_limit: true }, attempt: 0, at: Finishing { look: StartLimit, at: Read } } | job: Building
 9. Cloud walk: github_finish("start_limit"), settling by the grant as timed_out=true did (under Broken): re-reads the build and finds the grant (`ployz_client::sdk::github_build::github_finish`); inspect_grant is next (`ployz_client::sdk::github_build::github_finish`)
    row: building, github run 0, grant | Deployment: Queued | run: running | walk: Checking { check: 0, seen: Seen { woken: false, start_limit: true }, attempt: 0, at: Finishing { look: StartLimit, at: Inspect { ended: None } } } | job: Building
10. Cloud walk: github_finish("start_limit"), settling by the grant as timed_out=true did (under Broken): inspect_grant reads the grant on its Machine: Pushed(None) (`ployz_client::sdk::github_build::grant_read`)
    row: building, github run 0, grant | Deployment: Queued | run: running | walk: Checking { check: 0, seen: Seen { woken: false, start_limit: true }, attempt: 0, at: Finishing { look: StartLimit, at: Settle(Skipped(RanOutOfTime)) } } | job: Building
11. Cloud walk: github_finish("start_limit"), settling by the grant as timed_out=true did (under Broken): settle: github_end accepts Skipped "the run ran out of time" from the run that holds the build, and writes it pending
    row: pending, github none, github_skipped | Deployment: Queued | run: running | walk: Checking { check: 0, seen: Seen { woken: false, start_limit: true }, attempt: 0, at: LimitCancel { waiting: false } } | job: Building
```

Each row is one step, named for who takes it: Cloud walk, Runner, Runner's second check-in (with two requests), Deployment runner, User, GitHub, Grant's Machine, First try's hand-off or Clock. The line under it is the state after the step:
- `row` is the build's `config_build` row: its status, its `github` (run, grant, the final report's end) and whether `github_skipped` is set. "grant" is the job's request's grant, "second grant" the second request's.
- `Deployment` is queued or cancelled. `run` is whether GitHub says the run completed, whether Cloud sent its cancel, whether the runner pushed, and whether the grant's Machine lost the grant ("grant lost").
- `walk` and `job` are each actor's next step: `Walk::Checking`'s `at` names the `checkStoreGithubBuild` statement next, and `attempt` counts the step's runs before this one.

A row that skips a guard says "(under Broken)" when a flag is set.

A test that fails inside `assert_properties` (`the_code_keeps_a_started_run`) reports only the first property it finds broken, and prints the raw actions instead of the rows. An action is `Action { who, pick }`: `who` is `Walk`, `Job`, `Again`, `Servers`, `User`, `Github`, `Machine`, `Delayed` or `Clock`, and `pick` is `Go` or the choice the step made (`PastBudget`, `GithubDown`, `Grant(..)`, `Mint(..)`, `Push`, `ReportBuilt`, `ReportFailed`, `Quit`, `Crash`). To see the rows, call `breaks` with that model and property in a scratch test.

## Real bug or model error

A counterexample is a **lead**, not a verdict. Before calling it a bug, confirm each step of the story against the code it cites. Each `At`, `Finish`, `Job`, `Branch` and `Why` variant's doc comment names its code, and `reads_as` prints the statement each step copies.

- If a step does something the code cannot, fix the model and say so. The usual suspects:
  - `offers`, which decides what each actor can do in each state;
  - `BuildHandoff::check`, for `checkStoreGithubBuild`'s ladder and the cancels its looks owe;
  - `BuildHandoff::finish`, for `github_finish` and `settle`;
  - `State::github_end`, `check_in`, `pre_check` and the job's `Reporting` arm, for the Store's guards;
  - `BuildHandoff::hand_off` and `start`, for `github_dispatched` and `recordStoreGithubBuild`;
  - `end_github_builds` and `user`, for `github_stop` and a user's cancel;
  - `BuildHandoff::servers`, for `record`'s guard.
- If every step matches the code, it is a finding. Keep the property and the model as they are, since weakening either to go green hides the bug.

## Breaking a guard yourself

Set its `Broken` flag through `code_without`. That changes one model, so only the tests that set the flag see it. Add `--no-fail-fast` to the nextest command, so every red test is listed.

Each flag breaks only the `always` property its test names, and each test fails without its flag. To break a guard that has no flag, edit the model. Each break below was applied alone (B21's two edits together) to `core/crates/ployz-verify/src/build_handoff.rs`, or to `core/crates/ployz-decide/src/github_build.rs` where the break says so, run with `--no-fail-fast`, reverted, and turned exactly the tests it names red at the commit before `sync:` moved to 968b8078. The model changed since (the cancel order, `github_stop`, `Held`, `stop_later`), so B8 and B24 below show the edit as it reads now, and their red lists were not re-measured; B11, B17 and B26 were run at the current `sync:`. B6 to B9, B22 and B24 make a flag do nothing, so the tests that need it go red; `timed_out()` sets `start_limit_reads_the_grant`, so B9 turns its tests red too.

**B1. a timed-out look answers Waiting where it settles Skipped "the run ran out of time".** Red: `the_code_keeps_a_started_run`, `timed_out_breaks_only_the_finding`, `timed_out_passes_on_a_run_that_checked_in`.

In `after_read` (`core/crates/ployz-decide/src/github_build.rs`), which the model calls:

```diff
-_ if look == GithubLook::Budget => Ending::Skipped(Why::RanOutOfTime),
+_ if look == GithubLook::Budget => return None,
```

**B2. a timed-out look reads Unreachable as Waiting.** Red: `the_code_keeps_a_started_run`, `timed_out_breaks_only_the_finding`, `timed_out_fails_a_run_that_checked_in_when_its_machine_is_unreachable`.

In `after_read`:

```diff
-GrantRead::Unreachable if !look.timed_out() => return None,
+GrantRead::Unreachable if true => return None,
```

**B3. the property's settle clause dropped.** Red: `the_start_limit_needs_its_look`, `the_start_limit_needs_the_unstarted_guard`, `timed_out_breaks_only_the_finding`, `timed_out_fails_a_run_that_checked_in_when_its_machine_is_unreachable`, `timed_out_needs_the_unstarted_guard`, `timed_out_passes_on_a_run_that_checked_in`.

```diff
-                        if limit && started {
-                            state.limit_took = true;
-                        }
```

**B4. the property's cancel clause dropped.** Red: `the_start_limit_needs_the_done_gate`.

```diff
-                if state.row.started_on(RUN) {
-                    state.limit_took = true;
-                }
```

**B5. the settle clause's `started` is always false.** Red: `a_later_look_ends_the_run_the_start_limit_waited_for`, `a_retried_start_s_run_that_checked_in_keeps_its_build`, `the_code_keeps_a_started_run`, `the_start_limit_needs_its_look`, `the_start_limit_needs_the_unstarted_guard`, `the_start_limit_waits_for_the_finding_s_run`, `timed_out_breaks_only_the_finding`, `timed_out_fails_a_run_that_checked_in_when_its_machine_is_unreachable`, `timed_out_needs_the_unstarted_guard`, `timed_out_passes_on_a_run_that_checked_in`.

```diff
-let started = state.row.started_on(RUN);
+let started = false;
```

**B6. unstarted_ignores_grant made a no-op.** Red: `the_start_limit_needs_the_unstarted_guard`, `timed_out_needs_the_unstarted_guard`.

```diff
-End::Unstarted(_) if broken.unstarted_ignores_grant => EndKind::Failed,
+End::Unstarted(_) if false => EndKind::Failed,
```

**B7. check_in_unguarded made a no-op.** Red: `the_check_in_guard_refuses_a_cancelled_deployment`, `the_check_in_guard_refuses_a_second_grant`.

```diff
-if !self.broken.check_in_unguarded
-    && !github_check_in_holds(state.row.hold(RUN), wanted)
+if !github_check_in_holds(state.row.hold(RUN), wanted)
```

**B8. cancel_ignores_done made a no-op.** Red: `the_start_limit_needs_the_done_gate`.

```diff
-GithubLook::StartLimit if owed || self.broken.cancel_ignores_done => {
+GithubLook::StartLimit if owed => {
```

**B9. start_limit_reads_the_grant made a no-op.** Red: `the_start_limit_needs_its_look`, `timed_out_breaks_only_the_finding`, `timed_out_fails_a_run_that_checked_in_when_its_machine_is_unreachable`, `timed_out_passes_on_a_run_that_checked_in`.

```diff
-let called = if look == GithubLook::StartLimit && self.broken.start_limit_reads_the_grant {
+let called = if false {
```

**B10. the start limit's look gone.** Red: `the_check_in_guard_refuses_a_second_grant`, `the_code_keeps_a_started_run`, `the_start_limit_on_each_edge_state`, `the_start_limit_waits_for_the_finding_s_run`.

In `first` (`core/crates/ployz-decide/src/github_build.rs`): every look reads the grant once the run checked in.

```diff
-Taken::Granted(grant) if look != GithubLook::StartLimit => First::ReadGrant(grant),
+Taken::Granted(grant) => First::ReadGrant(grant),
```

**B11. the check-in ignores the Deployment.** In `github_check_in_holds`. A user's cancel ends the build in its own write, so only a test with `stop_later` can see this. Red at the current `sync:`: `a_deployment_whose_builds_stop_later_keeps_every_promise`.

```diff
-matches!(building_on, Some(Hold::Dispatched | Hold::Accepted)) && in_flight
+matches!(building_on, Some(Hold::Dispatched | Hold::Accepted))
```

**B12. the check-in ignores a grant.** Red: `the_check_in_guard_refuses_a_second_grant`.

In `github_check_in_holds`:

```diff
-matches!(building_on, Some(Hold::Dispatched | Hold::Accepted)) && in_flight
+building_on.is_some() && in_flight
```

**B13. wake does nothing.** Red: `the_code_keeps_a_started_run`, `timed_out_breaks_only_the_finding`.

In `State::wake`, after `} = self.walk`:

```diff
-        {
+            && false
+        {
```

**B14. Inngest never retries.** Red: `the_code_keeps_a_started_run`, `timed_out_breaks_only_the_finding`.

```diff
-let retried = attempt < RETRIES;
+let retried = false;
```

**B15. the pre-check ignores the grant.** Red: none (see below).

```diff
-.is_some_and(|github| github.grant.is_none());
+.is_some();
```

**B16. runEnded always running.** Red: `the_code_keeps_a_started_run`, `timed_out_breaks_only_the_finding`.

```diff
-let says_ended = state.completed && !github_unreachable;
+let says_ended = false && !github_unreachable;
```

**B17. the start limit also cancels when finish answers Waiting or owes nothing.** Red at the current `sync:`: `the_code_keeps_a_started_run`, `the_start_limit_waits_for_the_finding_s_run`, `the_check_in_guard_refuses_a_second_grant`, `timed_out_passes_on_a_run_that_checked_in`, `a_deployment_whose_builds_stop_later_keeps_every_promise`.

```diff
-GithubLook::StartLimit if owed || self.broken.cancel_ignores_done => {
+GithubLook::StartLimit if true || self.broken.cancel_ignores_done => {
```

**B18. the grant's Machine never loses a grant.** Red: `the_code_keeps_a_started_run`, `timed_out_breaks_only_the_finding`.

```diff
-if granted && !state.lost {
+if false && granted && !state.lost {
```

**B19. inspect reads a lost grant's push.** Red: `the_code_keeps_a_started_run`, `timed_out_breaks_only_the_finding`.

```diff
-let read_push = state.pushed && !state.lost;
+let read_push = state.pushed;
```

**B20. one look.** Red: `a_later_look_ends_the_run_the_start_limit_waited_for`, `a_retried_start_s_run_that_checked_in_keeps_its_build`, `the_code_keeps_a_started_run`, `timed_out_breaks_only_the_finding`.

```diff
-const MAX_CHECKS: u8 = 3;
+const MAX_CHECKS: u8 = 1;
```

**B21. the start limit settles by the grant once the run checked in.** Two edits, applied together: B10's in `first`, and the one that keeps that step's `reads_as` in step. Red: the same set as B10.

```diff
-if look == GithubLook::StartLimit && by == Finisher::Walk && !model.broken.start_limit_reads_the_grant {
+if false && look == GithubLook::StartLimit && by == Finisher::Walk && !model.broken.start_limit_reads_the_grant {
```

**B22. record_ignores_github made a no-op.** Red: `record_needs_its_github_guard`.

```diff
-let ok = !github || self.broken.record_ignores_github;
+let ok = !github;
```

**B23. record takes every report.** Red: `a_retried_start_needs_its_second_read`, `record_needs_its_github_guard`.

```diff
-let ok = !github || self.broken.record_ignores_github;
+let ok = true;
```

**B24. start_leaves_held_run made a no-op.** Both its uses in `BuildHandoff::start`:

```diff
-let recorded = Self::hand_off(state, commit, self.broken.start_leaves_held_run);
+let recorded = Self::hand_off(state, commit, false);
-                        if self.broken.start_leaves_held_run {
+                        if false {
```

**B25. the Servers report before the walk returned.** Red: `a_retried_start_needs_its_second_read`, `record_needs_its_github_guard`, `the_check_in_guard_refuses_a_second_grant`, `the_code_keeps_a_started_run`, `timed_out_breaks_only_the_finding`.

```diff
-                    && state.walk == Walk::Done
```

**B26. Cloud cancels at the start limit before the Store settles.** The order before the Store decided each cancel. In `BuildHandoff::check`'s `At::AskingGithub` arm:

```diff
-                finishing(GithubLook::StartLimit)
+                Some(At::LimitCancel { waiting: false })
```

Red at the current `sync:`, 13 of 22 with a scratch `breaks(code(), STARTED_RUN_KEPT)`: `a_deployment_whose_builds_stop_later_keeps_every_promise`, `a_later_look_ends_the_run_the_start_limit_waited_for`, `a_retried_start_follows_the_held_run`, `a_retried_start_s_run_that_checked_in_keeps_its_build`, `record_needs_its_github_guard`, `the_check_in_guard_refuses_a_second_grant`, `the_code_keeps_a_started_run`, `the_start_limit_needs_the_unstarted_guard`, `the_start_limit_waits_for_the_finding_s_run` and the four `timed_out_*` tests. The scratch story ends: the start limit reads no grant, the run checks in, and Cloud cancels it while it holds the build with its check-in committed.

B15 turns nothing red: the Store's own guard (`decide::github_check_in_holds`) refuses the same check-in, so no property needs the pre-check's grant half. It is the code's, so the model keeps it.

To make one `COVERAGE` row unreachable, put `false && ` inside its closure, before the body. A one-line predicate becomes `reached: |_, state| false && took(state, …)`; a block predicate becomes `reached: |_, state| false && { … }`. Each of the 74 rows of the model before the record step was made unreachable that way, alone, and turned `the_code_keeps_a_started_run` and `timed_out_breaks_only_the_finding` red (plus the test that asks for the row by name, where one does). The rows have changed since (the record step, `github_stop`, `Held`), and that sweep was not run again.

## Bounds and blind spots

The bounds, and why each leaves out no new state:
- **One run, one check-in request by default.** A run's check-in is the one request the model's job sends. `the_check_in_guard_refuses_a_second_grant` runs two (`requests: 2`), for the guard's grant half. The Action's `prepare.sh` sends one check-in. A retried record never dispatches a second run: it writes the run the start asked for. With one run, `heldRun`'s read after a refused write never finds a run to follow.
- **One late write.** Only the start's write can commit late (`Who::Delayed`), and the model's record step answers. A record whose caller gave up may commit at any later point: no bound on a COMMIT holds. Every Store write takes the Environment's row lock first and keeps it until its commit ends, so each later write waits for a record still committing, and Cloud decides only from a write or a read after one. Once the step's retries run out, the walk never hands the build to the Servers. The function's `onFailure` stops only runs the Store recorded, so on its last try the record step gives up a run Cloud dispatched (`giveUpRun`): it first passes the build on (`githubSkip` with the run), which waits for any record still committing, owes the run its cancel when it commits, and makes `github_dispatched` refuse every later record. If the Store doesn't answer, the run is left alone; should its record commit later, it holds the build only until failure cleanup (`stopStoreDeploymentRun`), whose stop owes it a cancel. A push's own run, which the Store marks (`GithubRun::push`), is never cancelled.
- **Three looks** (`MAX_CHECKS`). The start limit's look is the first after the start window ran out, and the next ends a run it waited for. An early wake at check 0 moves the start limit to check 1, so its later look is check 2. With one look (B20 above), the rows "after the start limit waited for a run that checked in, …" are never reached.
- **One crash by default,** within Inngest's `retries: 2`. `the_check_in_guard_refuses_a_second_grant` runs with no crash.
- **One attempt.** Attempts and owners (`github_begin`) are not modeled: the model's attempt owns the Deployment throughout, so `newer` refusals never happen.
- **No sweep.** The minute cron's `cancelOwedGithubRuns` is left out (Cancels are debts, above).
- **No clock but the start window.** The walk's start deadline is `START_WITHIN_MINUTES` after its first `github-open`, and `Who::Clock` runs it out at any step after that while the start limit's look is owed (`State::window_over`). Each wait times out at its `Until`, as `startLimitWait` picks it: the window's end while the look is owed, `START_LOOK_NOW` once the window ran out before the wait began, and `GITHUB_CHECK_INTERVAL` once the look ran (`State::limit_owed`). A wake inside the window proves nothing, and a wake at `START_LOOK_NOW` still gets the start limit's look; a window-end wait whose window ran out has already timed out, so no wake reaches it. The budget can be past whenever the run checked in, and every wait can time out or take an event. That leaves out timing, not orders.
- **A next Builder.** The model's walk has one (`target.hasNext`), so it has a start window. Without one, `limitOwed` is false at every check, and a look with no grant returns waiting. With one, a look reads a run with no grant as waiting only inside the window, after a wake GitHub didn't confirm: the row "a wake GitHub doesn't confirm, inside the start window, leaves a run with no grant waiting".
- **An installation the Organization can use** (`installationRefusal`). Losing it returns `{ failed }`, and the walk's `github-failed` step fails the Deployment, then its `github-stop` step runs `cancelStoreGithubBuilds`; `stopGithubInstallationBuilds` only wakes the walk. `stop_later` models that exit's order, the Deployment out of flight before its builds stop. Neither is the start limit.
- **GitHub ends the run** only after Cloud's cancel or once the job exited. A job inside a request when GitHub ends it finishes that request first (Cloud web serves it) and exits after. The steps a request takes after the run completed read nothing GitHub holds, so the same states are reached as when GitHub ends the run right after the request.
- **A rule build** runs on the run its push started, which Cloud follows (`followPushRun`) rather than dispatches. Its start differs: both tries of a retried start record the same run, which `github_dispatched` answers `Held`, so the walk follows it whichever write commits first; a run that ended before Cloud followed it is rerun once (`githubClaimRerun`, `rerunGithubRun`) unless its cohort already closed, and is passed on when GitHub shows no new attempt (`UNSEEN_RERUN`); and a push run's record once its cohort closed is passed on (`COHORT_CLOSED`). Its check-in differs more: the cohort's one check-in moves each build to an `Accepted` hold, which the start limit's Unstarted refuses (it settles only a `Dispatched` hold) and the budget and Ended looks fail as `Unbuilt` (`decide::first`), and a final Failed or out-of-time report from an `Accepted` or `Dispatched` hold fails the build (`store::github_report`). This model has no `Accepted` hold, so it says nothing about those: `core/crates/ployz-verify/src/build_cohort.rs` models the cohort ("a build the run held at its check-in is never passed on") and has no skill of its own. Its grant (`grantRuleBuild`) is this model's check-in (What the model copies).
- **Events.** A wait gets the run's event only while it waits; an event sent at another time is lost, as `step.waitForEvent` loses it. The report, the webhook and a stop share the run's one end event (`sendEventAtMostOnce`, `githubRunEndedId`, `State::end_sent`): the first to send it wakes the walk if it waits, and every later one is dropped, as is a send that fails. A wake only ends the wait: the look that follows ends the build only on GitHub's `runEnded` or, with a grant, the Store's `build.ended`. A lost wake leaves the wait to time out, and that look finds the run ended: the row "a run whose end's wake was lost is found ended when the next wait times out".

The lift. Set `const MAX_CHECKS: u8 = 4;`, add this test to the `tests` module, run it in release, and revert both:

```rust
#[test]
fn scratch_lifts() {
    for (name, model) in [
        ("timed out, 2 crashes", BuildHandoff { crashes: 2, ..timed_out() }),
        ("the code, 2 crashes", BuildHandoff { crashes: 2, ..code() }),
        ("timed out, 2 requests, 1 crash", BuildHandoff { requests: 2, ..timed_out() }),
        ("the code, 2 requests, 1 crash", BuildHandoff { requests: 2, ..code() }),
    ] {
        let start = std::time::Instant::now();
        let checker = model.checker().threads(4).spawn_bfs().join();
        let broken: Vec<_> = [
            STARTED_RUN_KEPT,
            NO_GRANT_AFTER_CANCEL,
            ONE_GRANT_PER_RUN,
            NO_SERVER_ON_GITHUB_BUILD,
            SERVERS_REPORT_LANDS,
        ]
            .into_iter()
            .filter(|property| checker.discovery(property).is_some())
            .collect();
        let unreached: Vec<_> = COVERAGE
            .iter()
            .filter(|row| (row.on)(&model))
            .filter(|row| checker.discovery(row.name).is_none())
            .map(|row| row.name)
            .collect();
        println!(
            "LIFT {name}, {MAX_CHECKS} checks: {} states in {:?}; always broken: {broken:?}; rows unreached: {unreached:?}",
            checker.unique_state_count(),
            start.elapsed()
        );
    }
}
```

```
cd core && cargo nextest run -p ployz-verify build_handoff::tests::scratch_lifts --no-capture --cargo-profile release
```

At the commit before `sync:` moved to 968b8078 each timed-out model broke only `STARTED_RUN_KEPT`, each model of the code broke no `always` property, and every row its model can reach was reached; the whole command took 280 s wall. The lift was not run again at the current `sync:`.

Left out:
- **The job's own work.** The Action, between its check-in and its reports, is not in this repo. The model's job pushes, sends a final report of Built (after a push) or Failed, or stops.
- **Batches without an end**, which change only `received` and the log.
- **A Built final report without a push**, which `github_finish` settles Skipped "the run ended without pushing an image"; the model reaches that end through a job that stops.
- **hasNext false,** the Deployment running or cancelling during the walk, and a user cancelling twice.
- **What a step costs**, and whether GitHub, a Machine or the Store answers within its timeouts, beyond the crash.

A green model says nothing about them. Cover the code with:

```
cd core && cargo nextest run -p ployz-store --test integration -E 'test(/^git::/) & test(github)'
cd dashboard && pnpm install --frozen-lockfile && pnpm sdk
cd dashboard && pnpm exec vitest run --project postgres src/modules/config-store/store-github-builds.postgres.test.ts
```

Each line starts from the repo root and changes into `core` or `dashboard` itself. The second installs the dashboard's packages, then `pnpm sdk` runs `core/scripts/build-cloud-sdk.sh`, which fetches the native SDK the third loads from the artifact cache worktrees share, keyed by the SDK's sources, and builds it with Cargo only when the cache has no match; it then runs the SDK's contract and Node tests. Without it, the third fails with `Cannot find module './ployz-sdk.node'`. The third starts its own Postgres through Docker. Their test counts were last recorded at the old sync and were not rerun here.

## Follow-ups

- **A run that pushed and reported Built can be passed on as one that "ended without pushing an image".** This is on main, apart from the start limit.
  - **How.** A Machine forgets every grant when its daemon restarts, and a grant once `GRANT_LIFETIME` passes (`core/crates/ployzd-core/src/management/build_grant.rs`, module doc and `BuildGrants::inspect`). Its `inspect` then answers NotFound, "this Machine holds no such Build Grant; it expired or the daemon restarted", even for a grant that received the push. `sdk::grant_read` reads NotFound as `Pushed(None)`. With the run's Built report recorded, `github_finish` settles Skipped "the run ended without pushing an image" at an Ended look, or "the run ran out of time" at the budget (`decide::after_read`), in place of Built. `github_end` puts the build back to pending with that reason.
  - **What follows depends on the Build Order.** With the Servers in it, they build it again. Without them, as in a GitHub-only order, the Deployment fails with, for a Service named `web`, "Build failed. web: the run ended without pushing an image. No other Builder in your Build Order can take it" (`then_sentence` in `core/crates/ployz-model/src/rpc_error/error_chain.rs`; `docs/user/troubleshooting/builds.md`). The model always has a next Builder, so its rows cover only the rebuild.
  - **What a user sees.** The build's log gains "GitHub skipped: the run ended without pushing an image" (`store::github_end`). `ployz deploy` prints "GitHub skipped it: the run ended without pushing an image" under the build (`core/crates/ployz/src/handlers/deploy.rs`, `core/crates/ployz/src/handlers/deploy/progress.rs`). The dashboard's build panel shows the build's message in red above its log, unless the Deployment's failure reason already carries it (`RunPanel.tsx` under `dashboard/src/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/deployments/`), until the Servers' report replaces the message.
  - **Bet 8.** The Machine answered that it holds no such grant, not that nothing was pushed, so "the run ended without pushing an image" is "Certainty the observer lacks" (`core/DESIGN.md`).
  - **The model.** The two rows "after the grant's Machine lost a grant that received the push, …" reach the inspect that reads nothing pushed for a Built report, with its Skipped settle next, on the code and under `timed_out()` (`lost_after_built`).
  - **Timing.** The grant's 3 hours start at its mint (`GRANT_LIFETIME`, `BuildGrants::mint`). The mint finishes before the separate Store call that records the check-in, whose time the Store stamps as `checked_in_at`, and Cloud's 2-hour budget counts from that stamp (`GITHUB_RUN_BUDGET_MS`). A daemon restart drops the grant whenever it happens.
  - **Not known.** Losing the grant does not by itself remove the image: the grant's proxy forwards the push to the Machine's image ingest, and the grant itself holds only the pushed digest. Whether the ingest still serves the image after a real restart or expiry was not measured. Nor was how often a daemon restarts between a push and Cloud's look. No issue is filed.

## Keep the model in step

When a change alters a writer or reader of the build row's GitHub fields, or a step of the walk, change the model in the same PR. Examples: a new `github_finish` caller, a new end, a guard on `record`, a change to the order of `checkStoreGithubBuild`'s looks and cancels.

1. Update the function that copies the product function you changed, and the `reads_as` arm that prints it:
   - `checkStoreGithubBuild`: `BuildHandoff::check` and `At`.
   - `walkGithub` and `storeGithubBuildOpen`: `BuildHandoff::walk` and `Walk`.
   - `github_finish`, `settle` and `inspect_grant`: `BuildHandoff::finish`, `Finish`, `Finished` and `GrantRead`.
   - `github_end`: `State::github_end`.
   - `github_check_in`, `mint`, the old-mint skip and the enforcing Machine's refusal, and `github_rule_grant`, `mint_off_departing` and `rule_build`: `BuildHandoff::pre_check`, `check_in`, `CheckIn` and `Mint`.
   - `github_report` and `recordStoreGithubBuildSteps`: the job's `Reporting`, `Finishing` and `Waking` arms.
   - `github_stop`, `end_github_builds` and `cancelStoreGithubBuilds`: `BuildHandoff::end_github_builds`, `At::Stopping` and `At::StopCancel`.
   - the user's cancel and `cancelDeploymentOwedRuns`: `BuildHandoff::user` and `User`.
   - `record`: `BuildHandoff::servers` and `Servers`.
   - `prepareStoreGithubBuild`'s reads, `recordStoreGithubBuild`, `github_dispatched` and the record step in `startGithubBuilds`: `BuildHandoff::start`, `hand_off`, `Start`, `Recorded`, `Who::Delayed` and `init_states`'s retried state. Its followed push run, `followPushRun` and the rerun: the "A rule build" bullet under Bounds and blind spots.
2. If the change adds a guard, add a `Broken` flag that removes it, and a test naming the property it keeps.
3. If the change alters what a look settles, keep `timed_out()` as the start limit before `GithubLook`, and keep its tests, since their printed paths are the record of what the start limit's look keeps out.
4. If the change adds a branch, add a `COVERAGE` row whose predicate requires the branch it names (`took`).
5. Every `State` field is read: `deployment`, `row`, `pushed` (by `finish`'s inspect), `lost`, `cancelled` and `completed` (by `offers` and `runEnded`), `window_over`, `limit_owed` and `end_sent` (by `offers`, the walk's waits and `wake`), `walk`, `job`, `again`, `user`, `crashes` (by `offers`), `limit_took` (by `STARTED_RUN_KEPT`), `limit_waited` (by the rows), `granted_after_cancel` (by `NO_GRANT_AFTER_CANCEL`), `grant_replaced` (by `ONE_GRANT_PER_RUN`), `retried` (by the rows and `start`), `delayed` (by `offers`), `servers` (by `offers`), `server_on_github` (by `NO_SERVER_ON_GITHUB_BUILD`), `servers_refused` (by `SERVERS_REPORT_LANDS`), `recorded` and `swapped` (by `FROZEN_COMMIT_KEPT`), `key_after_cancel` (by `NO_KEY_FOR_CANCELLED`) and `took` (by the rows). On the code `recorded` is always `Frozen` and the two ghosts stay false, so they split no state. A field that is only written still splits states, so remove one that nothing reads.
6. Move the header's `sync:` forward only after you confirmed each covered function still reads as the model says.

## Coverage

Each model step is a copy of code at the sync commit. Reread these when a diff touches them:

- `dashboard/src/modules/config-store/store-github-builds.server.ts`: `prepareStoreGithubBuild`'s follow of a held build and its followed push run (`followPushRun`, the rerun), `recordStoreGithubBuild` with `recordRun` and `giveUpRun`, `checkStoreGithubBuild` and its `finish`, `storeGithubBuildOpen`, `runEnded`, `checkInStoreGithubBuild`, `checkInRuleBuilds`, `grantRuleBuild`, `recordStoreGithubBuildSteps`, `heldGithubBuild`, `cancelStoreGithubBuilds`, `cancelOwed` and `cancelDeploymentOwedRuns`.
- `dashboard/src/modules/config-store/store-deployment.inngest.ts`: `walkGithub`, `startLimitWait`, `startGithubBuilds`, the `run-deployment` step's place after the walks, the `github-failed` and `github-stop` steps, and the function's `retries` and `concurrency`.
- `dashboard/src/modules/config-store/store-deployment.server.ts`: `runStoreDeployment`'s read of a refused report, and `stopStoreDeploymentRun`.
- `dashboard/src/modules/config-store/config-store.server.ts`: `afterWrite`'s cancel.
- `dashboard/src/routes/api/github/-webhook.handler.ts`: the `workflow_run` event.
- `dashboard/src/modules/inngest/outbox.server.ts`: `sendEventAtMostOnce`, which sends a run's end once.
- `core/crates/ployz-client/src/sdk/github_build.rs`: `github_check_in`, `mint`, `github_rule_grant`, `mint_off_departing`, `rule_build`, `github_report`, `github_finish`, `settle`, `inspect_grant`, `grant_read`.
- `core/crates/ployz-client/src/sdk/store_call.rs`: `bounded`, a call that times out while its work runs on.
- `core/crates/ployz-client/src/sdk/store_runner.rs`: the runner's Building report and its stop on a refused one.
- `core/crates/ployz-decide/src/github_build.rs`: `GithubLook`, `first`, `after_read`, `github_end_holds`, `github_check_in_holds` and `Why`, which the model calls.
- `core/crates/ployz-store/src/build/github.rs`: `github_dispatched`, `github_settle`, `github_run_end`, `held_by_owner`, `github_build`, `github_authorize`, `github_check_in`, `github_report`, `github_end`, `github_stop`, `end_github_builds`, `github_run_open` and `github_cancel_confirmed`.
- `core/crates/ployz-store/src/build/mod.rs`: `record`, `Stage`, `By`.
- `core/crates/ployz-store/src/deployment/lifecycle.rs`: `cancel`.
- `core/crates/ployz-store/src/deployment/record.rs`: `record`, the call for a runner's build report.
- `core/crates/ployzd-core/src/management/build_grant.rs`: `BuildGrants::mint`, `inspect`, `admit`, `GRANT_LIFETIME`.

The header's `sync:` commit is the commit this model was checked against. Code in the list above that changed after it has not been rechecked.
