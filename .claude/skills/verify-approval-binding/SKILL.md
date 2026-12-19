---
name: verify-approval-binding
description: Model-check that a person's yes (an approved Proposal's carried digest, a Drain's yes, a Device's access on a Machine) is weighed against the plan and the keys as they stand when its effect runs, with the Stateright model in core/crates/ployz-verify/src/approval_binding.rs. Use when a change touches a carried yes or a shortcut past one: Approval::carried in ployz-store's trusted.rs; Gate, approve, approve_retry, approve_shut_down, approve_cancel, approve_latest, move_asks or approve_move in ployz-store's review/approval.rs; publish's early return in review/publish.rs; gate, guard, remove or cancel in removal/mod.rs; shut_down or ask_taking_off in removal/due.rs; the Admit::Retry arm or latest in deployment/admit.rs; forgettable or cancel in deployment/lifecycle.rs; head's token in deployment/history.rs; handleConfigRequest or writeDecided in the dashboard's Config API; runCall, writeCall or decideProposal in proposals.server.ts; decide or PERSON_ONLY; gateOperation in operations/gate.server.ts; drainServer in operations.server.ts, stillCovered and executeDrainOnce in machines/server-drain.server.ts, drainPlan or drainRefusal in machines/server-operations.server.ts, or noteDrainStays in machines/server-drain-volumes.server.ts if a Drain starts moving Volumes again; the Engine drain's preflight, services_off or chosen_on in ployz-client's drain.rs; or ployzd-core's admission turns (turns.rs finish_*, the Installed turns, admit_installation, require_management_access), departure.rs's admit_removal and the turns container.rs takes.
covers:
  - core/crates/ployz-client/src/drain.rs
  - core/crates/ployz-core/src/service.rs
  - core/crates/ployz-store/src/branch/sync.rs
  - core/crates/ployz-store/src/deployment/admit.rs
  - core/crates/ployz-store/src/deployment/history.rs
  - core/crates/ployz-store/src/deployment/lifecycle.rs
  - core/crates/ployz-store/src/removal/due.rs
  - core/crates/ployz-store/src/removal/mod.rs
  - core/crates/ployz-store/src/review/approval.rs
  - core/crates/ployz-store/src/review/publish.rs
  - core/crates/ployz-store/src/trusted.rs
  - core/crates/ployzd-core/src/machine/local_machine.rs
  - core/crates/ployzd-core/src/machine/local_machine/admission.rs
  - core/crates/ployzd-core/src/machine/local_machine/call.rs
  - core/crates/ployzd-core/src/machine/local_machine/container.rs
  - core/crates/ployzd-core/src/machine/local_machine/departure.rs
  - core/crates/ployzd-core/src/machine/local_machine/ingress_doors.rs
  - core/crates/ployzd-core/src/machine/local_machine/management_client.rs
  - core/crates/ployzd-core/src/machine/local_machine/private_access.rs
  - core/crates/ployzd-core/src/machine/local_machine/switch.rs
  - core/crates/ployzd-core/src/machine/local_machine/turns.rs
  - dashboard/src/modules/agent/call-cloud.server.ts
  - dashboard/src/modules/config-store/store-asks.ts
  - dashboard/src/modules/machines/server-drain-volumes.server.ts
  - dashboard/src/modules/machines/server-drain.server.ts
  - dashboard/src/modules/machines/server-operations.server.ts
  - dashboard/src/modules/operations/gate.server.ts
  - dashboard/src/modules/operations/operations.server.ts
  - dashboard/src/modules/organization/permissions.ts
  - dashboard/src/modules/policy/decide.ts
  - dashboard/src/modules/proposals/proposals.server.ts
  - dashboard/src/modules/service-act/service-act.server.ts
  - dashboard/src/routes/api/config/-config.handler.ts
sync: 968b807846e9ff3cc14904f469b2e24c833a8c40
---

# Verify approval binding

One fault has been fixed again and again across Engine and Cloud: a yes checked against a different plan, or at a different moment, than the write it allowed. The model in `core/crates/ployz-verify/src/approval_binding.rs` replays each of those fixes and checks every gate against one property:

**Every effect runs the plan a valid yes was given for.** A request that carries a yes writes exactly the plan the person saw when they said yes, and only while the yes still counts: never an agent's; on a Machine, only from a key it accepts when the effect runs. The harm when it breaks: something runs under a person's name that they never saw, or after their Device was removed.

A yes reaches a write three ways, the model's `Signer`:

- **A person's**, in an approved Proposal's step: `runCall` in `dashboard/src/modules/proposals/proposals.server.ts` sends it in one Store call (`writeCall`, `asks: "every_deploy"`), or to `drainServer` through `callCloud`'s `act`. Nothing reaches the Drain's carried-digest path today: `decide` gives `server.drain` no ask (`NEVER_CONFIRMED` keeps it from `you:destroys`, and `agent:destroys` needs `place.destroys`, which `drainServer`'s `holding` passes none of), so no Proposal carries a Drain. The model keeps it because the code still binds it.
- **An agent's**: `decideProposal` takes `approvals:answer`, which `PERSON_ONLY` keeps from an agent. The Config API reads no `x-ployz-approval` at all (bbde8c6334).
- **Cloud's own**: `writeDecided` in `dashboard/src/modules/config-store/store-asks.ts`. When the Organization's rules ask about an agent's write only if it destroys something (`decide`'s `agent:destroys`), and the Store asks about a plan Cloud's `destroys` reads as destroying nothing, Cloud calls again with the digest the Store named and `asks: "destroys"`. Its first call carries no yes (`Wrote::yes`), so the property asks only that what it writes is a plan that needs no yes: one destroying nothing, or only forgetting (`Plan::runs_unasked`). `approve_skips_destroys` breaks that.

Every Proposal step asks on every Deploy and retry, so the Store's `carried` terms in `approve` (a Deploy), `approve_retry`, `approve_shut_down`, `approve_latest` and a removal retry's forget shortcut no longer decide anything for a person's yes. They still bind Cloud's own, which is why the breaking tests for those flags break through `Signer::Cloud`.

The model is a hand copy of the gates. Nothing calls the real Store, Cloud or daemon, so it drifts unless you keep it in step. Its module doc names the actors, and the `Write`, `Route`, `Command` and `Action` doc comments name the function each step copies; read them before changing anything.

## Run it

```
cd core && cargo nextest run --config 'profile.dev.package.ployz-core.opt-level=3' --config 'profile.dev.package.ployz-model.opt-level=3' --config 'profile.dev.package.ployz-authority.opt-level=3' -p ployz-verify --all-features --locked -E 'test(/^approval_binding::/)'
```

Under a second once built. PR CI doesn't run it: `rust-tests` in `.github/workflows/ci.yml` excludes `ployz-verify`, and the nightly `models` job in `.github/workflows/main.yml` runs every model. The model reads no dashboard code, so mirror a dashboard change into the model yourself and run it.

Green is 23 passing tests, in three groups:

- **The code holds.** `the_code_binds_every_yes_to_its_plan_and_moment` checks every command as it ships (Save, Deploy, Retry, RemovalRetry, ShutDown, Remove, Cancel, Move, Latest, Drain, the three Machine routes), prints each state count, and fails on any unreached `sometimes`: a branch the model can no longer reach makes a passing property meaningless. It leaves out the open path below, the change `open_paths` adds (a Cancel's Deployment starting).
- **The past bugs and guards.** Each test sets one `Broken` flag that restores the code before a fix, or removes a guard, and expects a counterexample. If one goes green, the guard stopped mattering or the model lost the path that shows it.
- **The open path.** One test passes because the shipped code breaks the property (below). When it is fixed, its test goes red: move its change into the shipped model and give the fix a `Broken` flag and a breaking test, as the others have.

| Fix | `Broken` flag | Command |
|---|---|---|
| f06d2a6351 | `person_yes_through_config_api` (a person's yes sent only on a second call), `approve_skips_yes` | Save, Deploy |
| 0f29e0d3f3 | `empty_save_skips_yes`, `forget_unbound`, `cancel_skips_unless_theirs` | Save, ShutDown, RemovalRetry, Cancel |
| 8836d08f2f | `retry_skips_yes`, `forget_skips_yes`, `shutdown_skips_yes`, `remove_skips_yes`, `cancel_skips_yes`, `move_skips_yes` | Retry, ShutDown, RemovalRetry, Remove, Cancel, Move |
| 1c93248b9b | `agent_yes_unrefused` (now `decideProposal`'s refusal), `gate_skips_yes`, `drain_runs_harmless` | Save, Drain |
| bad55e1aed | `drain_runs_gone` | Drain |
| 273b77fabc | `turn_trusts_arrival` | Machine, turned route |
| #4558 | `installed_trusts_arrival` | Machine, installed route |
| guard | `forget_unsigned` (a Forget served with no approval, as `main` did), `forget_trusts_arrival` | Machine, Forget route |
| #4567 | `engine_skips_globals` (drains beside a user Global, as `main` did) | Drain |
| #4567, round 4 | `engine_global_scoped`, `cloud_reads_unanswered` | Drain |
| guard | `engine_reads_unlisted_empty` | Drain |
| guard | `approve_skips_destroys` (Cloud's first, yes-less call writes a destroying plan) | Save, Deploy |

273b77fabc's teardown statements were removed in cfd221baf1, so its flag replays the shape (checked at arrival, run under a later turn) on what authorizes a call today, the caller's management access. Its other half, enforcement turned on while a call waited, cannot be expressed: every daemon has enforced since a03ef88eea.

## Read a counterexample

Each failing path prints as a numbered story, one step per row in the code's words, then the state:

```
 1. editor: the plan changes to one that destroys nothing
    plan=Harmless key=accepted exec=Ready wrote=nothing
 2. executor: the Proposal's step (runCall, writeCall) sends the yes into the write, approve_retry weighs it there (under Broken), and it runs
    plan=Harmless key=accepted exec=Ran wrote=Harmless under a yes that counts
```

`plan` is the plan as it stands, and `Asked` is the one the person said yes to. `key` is whether the Machine accepts the caller. A Drain's rows add `server`, the drained Server: the user Global that landed there, if any (`chosen` when it is a Service the Drain's scope chose, and the Drain step it landed before: `Gate`, `Compare`, `Read` for the Engine's first read, `Reread` for its second); what Cloud reads of it (`it now`, or `its last rows` once it stopped answering and the frame lists it `unanswered`); whether the Engine can list it; and whether its services are on. `wrote` is the effect and whether its yes counted when it ran. A Drain that runs beside a user Global writes `Global`. A break is any `wrote` other than `Asked under a yes that counts`. `assert_properties` prints raw actions instead; to read one as a story, call `breaks_ending` with that model in a scratch test.

## Real bug or model error

A counterexample is a lead. Check each row against the function it names (the `Write`, `Route` and `Action` doc comments give file and function) before calling it a bug.

- If a step does what the code cannot, fix the model and say so. The usual suspects are `store_gate`'s per-write shortcuts, `Facts::every` (which carrier asks on every Deploy), `Write::cloud_resends` (which writes Cloud says its own yes to), `ApprovalBinding::edits` (which plans the editor can reach, and when), `server_changes` (when the drained Server changes), `Plan::digest` (which changes the code's digest binds), and the Store write being one atomic step: it runs under the Environment's lock, which the editor's write takes too. A Drain destroys nothing in its digest's terms (`drainPlan` names no effects), so its edits move the preview, the Services it moves and leaves, or drop the Server from the frame. It is not one step: Cloud compares, the Engine lists the Server, turns its services off, lists it again, then drains and answers. It moves no Volume: a stateful Service stays, and `noteDrainStays` only words why on the report. A retry runs the compare again, so a change made during the dead attempt counts as before the retry's compare.
- If every step matches, it is a finding. Report it with the story, scored per AGENTS.md. Keep the property: weakening it to go green hides the bug.

## The open paths

Each is scored per AGENTS.md, filed when a user can reach it, and left in the code. Its test passes while the code breaks the property, except the last row, which the model does not cover.

| Issue | Test | What runs | F | S |
|---|---|---|---|---|
| #4555 (closed, not planned) | `a_cancel_s_yes_while_queued_stops_a_started_deployment` | A carried-digest case. `approve_cancel` binds the Deployment and the review version; Head's token counts only ended Deployments, so the runner's claim moves neither, and a carried yes to take a queued Deployment out of the queue stops it partway once it runs (`Plan::Started`). Nothing reaches it today: no rule asks before a cancel, so no Proposal carries one, and Cloud never says its own yes to one. | 1 | 4 |
| none | not modelled | A stop-first rollout of a Service with 2 replicas, live today. `last_in` lets the healthy copy go Out while the other crash-loops, counting it In from its rotation alone, so the Service has no serving copy until the rollout's new copy is healthy. The gap heals within the deploy, and no yes is weighed in it, so it sits outside this property. F×S = 6, under the fix bar. | 2 | 3 |

A Drain retires no Global. Up to #4567 it retired a user Global's copy on the drained Server past `last_in`, which counts a crash-looping copy elsewhere In, and past `wait_unlisted`, which a restarted proxy passes, so it could remove the last copy that served (four rows here, #4556 among them). A Full caller can still make a user Global: the Machine API admits a resolved Global spec (`ployzd-core`'s `admission.rs`, `Scope::Full`), and Compose accepted `deploy.mode: global` up to v0.1.2-beta.41. So the Drain refuses any user Global on its Server, chosen by its scope or not, and touches no system Global (`DrainScope::includes` drops `ployz-system`). `last_in` still counts a copy In from its rotation alone, which the rollout row meets outside a Drain.

`open(command)` in the tests turns on `open_paths`. `the_code_binds_every_yes_to_its_plan_and_moment` runs without it. There, a Drain meets every change to the drained Server that the code reads:
- A user Global lands before Cloud's gate or its last compare: `drainRefusal` refuses it (`CLOUD_REFUSES_GLOBAL`). One the scope left out lands after the compare: `chosen_on` refuses it at either Engine read (`ENGINE_REFUSES_UNCHOSEN` needs it outside the scope and after the compare). One that lands between the two reads refuses with services off (`OFF_REFUSED`).
- The Server stops answering Cloud before its last compare: the frame lists it `unanswered` (or `pending`, not yet heard), and `drainRefusal` refuses it though its last rows match the yes (`UNANSWERED_REFUSES` needs those rows to be the asked plan while the plan has moved on).
- The Server stops answering the Engine's listing: `chosen_on` refuses it, a Global there unseen (`UNLISTED_REFUSES`).

## Keep the model in step

When a change alters a gate on purpose, change the model in the same PR:

1. Update the matching arm of `store_gate`, `send_store`, `send_drain`, `run_drain` or `next_state`, citing the function it copies. A change to who may say yes, or to the `asks` a carrier sends, goes in `Signer`, `Facts::every` and `Write::cloud_resends`.
2. A new guard gets a `Broken` flag that removes it and a test that breaks the property without it. A guard with no failing variant is untested.
3. A new place a yes is weighed (a new Store write, a Cloud operation, a Machine route) becomes a `Write`, `Command` or `Route` with its edits, and joins `Command::ALL`.
4. Before handing off, break a guard in the shipped model so it lets a carried yes through (for example drop `!(carried && !broken.retry_skips_yes)` from `Write::Retry`'s shortcut, which Cloud's own yes then runs past), watch `the_code_binds_every_yes_to_its_plan_and_moment` go red, and put it back. Dropping only `carried &&` makes a shortcut stricter, so it stays green. A `sometimes` that names a window (`ENGINE_REFUSES_UNCHOSEN`, `OFF_REFUSED`, `UNANSWERED_REFUSES`) must check the window of its own change (`Landed::before`, `off`, `silent`), or closing it stays green: remove the change from that window, including from the attempt before an Inngest retry, and watch it go red.
5. Move the header's `sync:` forward only after rereading every covered function against the model.

## Bounds and blind spots

Bounds: one request carrying one yes to `Plan::Asked`; one edit of the plan, at any step before the request ends (for a Drain, only before Cloud's last compare); for a Drain, one user Global lands on the drained Server until the Engine's second read, the Server stops answering Cloud once until Cloud's last compare and stops answering the Engine once until that second read, and none comes back; one revocation of the caller's key; one Inngest retry of a Drain's step before the Engine is asked. A plan is one of eight kinds (`Plan`), so digests are equal exactly when plans are, except where `forget_unbound` restores the old collision and for `Started`, which the code's digest doesn't bind. The Organization has an approver, so Cloud sends `required` or a yes, never `not_required`. Cloud says its own yes only to the writes `agent:destroys` covers, when the Store's ask names the plan it first read.

Out of scope: a late change that narrows a Drain; what a request carrying no yes may do, including a forgetting shutdown, which asks nothing by design; a dashboard confirm; a Deploy that waits at an approval link and the proposal decision behind it; which commit a Deploy latest's `resolve_picks` finds (`approve_latest` binds the Services and the review version, not the commit); a Project-wide removal; a cancel of a removal Deployment; Cloud's other planned operations (`cleanNamespace`, `setServer`'s ingress-off); a Container creation's signed version, which `AdmittedSpec::still_holds` checks under the exclusive turn; and an Environment's ask settings changed mid-request. Cover those with the Store suites in `core/crates/ployz-store/tests/` (`review.rs`, `asks.rs`, `removal.rs`, `deployment.rs`), the dashboard's Postgres tests, and `ployzd-api`'s `machine_api/authorization_tests.rs`.

## Paths that weigh a yes

The model covers the Store writes, the Drain and the Machine routes above. These other paths take a carried yes and are not modelled. Every Cloud one weighs it in `gateOperation`. An approved Proposal's step (the dashboard carrying a digest) is compared exactly before anything else, the branch the Drain's gate copies, so `gate_skips_yes` replays 1c93248b9b for it. A person's own `ployz` carries the digest Cloud asked it for (`yoursToAnswer`, `decide`'s `you:destroys`, which covers no Drain, upgrade, Volume move or resize, or Service start, stop, restart or move). That digest is compared only while the plan still confirms: `decide` allows a plan with no effects and no `alwaysAsks` before it, so a yes to a plan that moved to one destroying nothing runs that plan, 1c93248b9b's shape on a plan that needs no yes. What runs after the gate differs per path, which is why none was added.

| Path | Modelled | Why not, and what covers it |
|---|---|---|
| Server remove (`removeServer`, `operations.server.ts`) | no | Gated on `planRemove` at the request; the run deletes the Data Loss the request confirmed, not what a later read finds. `machine-removal.server.postgres.test.ts`, `machine-removal.inngest.test.ts`. |
| Server forget (`forgetServer`) | no | Remove with no reset and no Data Loss. The same tests; `verify-member-removal` for how Members keep it out. |
| Service stop and restart (`actService`) | no | `interrupts` binds the Service, and the Server with `only`, never its copies. `claimServiceAct` reads the copies when its run claims, so a replica that appears after the gate is stopped or restarted too. That is the Service the ask named, so the yes covers it (F2, S1; not filed). `service-act.inngest.postgres.test.ts`. |
| Bulk Server forget (`forgetServers`) | no | The Drain's compare-then-recheck shape: `forgetCluster` refuses when the Servers changed since `check`, inside one Cloud write. `forget-servers.server.postgres.test.ts`. |
| Organization removal (`removeOrganization`) | no | Gated through `gateOperation`, then one Cloud teardown. `organization-removal.server.postgres.test.ts`. |
| Cluster rename (`renameAsked`) | no | `alwaysAsks` with no effects; the run writes the name the request asked for. `cluster-name.server.postgres.test.ts`. |
| Ingress Door switch (`switchAsked`) | no | Its run moves the hostnames it reads later, the Drain's late-read shape (#4556). Not checked against this model; the next one to add. `doors.server.postgres.test.ts`. |
| A dashboard session's version after its window (`versions_admit` in ployzd's admission.rs) | separately | `session_version.rs` in the same crate: a breached Cloud replays any session-signed version to any Machine after End or expiry, and it must be refused unless a Member admitted that version while the session was live. `cargo nextest run -p ployz-verify session_version`; `receipts_stand_for_exactly_their_own_work` must pass, and each of its broken variants, such as `taking_any_version_after_the_window_lets_cloud_replay_one`, must break it. |
| Member role change, member removal, invite revocation | no | `defineCommand` runs `gateOperation`, then `run` in the same request, not in one transaction. `members.functions.postgres.test.ts`, `invitation.server.postgres.test.ts`. |

## Coverage

Reread these when a diff touches them:

- `core/crates/ployz-store/src/trusted.rs`: `Approval`, `Approval::carried`, `Asks`.
- `core/crates/ployz-store/src/review/approval.rs`: `bound`, `Gate::new`, `Gate::carried`, `asks_retry`, `ask`, `approve`'s shortcut, `approve_shut_down`, `approve_cancel`, `approve_latest`, `approve_retry`'s shortcut, `move_asks`, `approve_move`.
- `core/crates/ployz-store/src/review/publish.rs`: `publish`'s nothing-staged return.
- `core/crates/ployz-store/src/removal/mod.rs`: `remove`'s call to `gate`, `gate`, `cancel`.
- `core/crates/ployz-store/src/removal/due.rs`: `shut_down`, `ask_taking_off`.
- `core/crates/ployz-store/src/deployment/admit.rs`: `queued`'s `Admit::Retry` arm, `retry_review`, `latest`.
- `core/crates/ployz-store/src/deployment/lifecycle.rs`: `forgettable`, `cancel`.
- `core/crates/ployz-store/src/deployment/history.rs`: `head`'s token.
- `core/crates/ployz-store/src/branch/sync.rs`: the Sync's `move_asks` and `approve_move` in one transaction.
- `dashboard/src/routes/api/config/-config.handler.ts`: `handleConfigRequest`, which reads no yes and writes through `writeDecided`.
- `dashboard/src/modules/config-store/store-asks.ts`: `writeDecided`, `approvalAsks`.
- `dashboard/src/modules/proposals/proposals.server.ts`: `decideProposal`, `runCall`, `writeCall`, `askerCaller`.
- `dashboard/src/modules/organization/permissions.ts`: `PERSON_ONLY` holding `approvals:answer`.
- `dashboard/src/modules/policy/decide.ts`: `decide`, `destroys`, `agent:destroys`, `you:destroys`, `NEVER_CONFIRMED`.
- `dashboard/src/modules/operations/gate.server.ts`: `gateOperation`, `operationDigest`.
- `dashboard/src/modules/agent/call-cloud.server.ts`: `act`'s `approved` into `drainServer`.
- `dashboard/src/modules/operations/operations.server.ts`: `drainServer`.
- `dashboard/src/modules/machines/server-drain.server.ts`: `stillCovered`, `executeDrainOnce`, `requestCliServerDrain`, `requestServerDrain`, `previewServerDrain`.
- `dashboard/src/modules/machines/server-operations.server.ts`: `drainPlan` (no effects), `drainRefusal`, `unseenDrain`.
- `dashboard/src/modules/machines/server-drain-volumes.server.ts`: `noteDrainStays`, which runs after the Engine's answer and moves nothing.
- `core/crates/ployz-client/src/drain.rs`: `preflight`'s first listing, `services_off`'s second, and `chosen_on`, which refuses an unlisted Server and any user Global on it, chosen or not; `DrainScope::includes`.
- `core/crates/ployz-core/src/service.rs`: `observed_global_slot`, and `core/crates/ployzd-core/src/machine/local_machine/admission.rs`: the `Scope::Full` arm (how a user's Global reaches a Drain).
- `dashboard/src/modules/service-act/service-act.server.ts`: `claimServiceAct` (the table row above).
- `core/crates/ployzd-core/src/machine/local_machine/turns.rs`: `admit_installation`, `finish_mutation`, `finish_shared`, `finish_members`, `finish_keys`, `finish_volume_delete`, `finish_service`, `finish_create`, `finish_admitted`, `finish_installed`, and `Installed`'s `exclusive_turn`, `service_turn`, `free_turn` and `stop_turn`.
- `core/crates/ployzd-core/src/machine/local_machine.rs`: `require_management_access`; `local_machine/call.rs`: `checked_under`.
- `core/crates/ployzd-core/src/machine/local_machine/container.rs`: the turns `ContainerStep::StopThenRemove`, `ContainerStep::Remove` and `stop_out_of_rotation` take inside `finish_installed` work; `private_access.rs` and `ingress_doors.rs`: their `exclusive_turn` calls.
- `core/crates/ployzd-core/src/machine/local_machine/departure.rs`: `forget`, `admit_removal`.
- `core/crates/ployzd-core/src/machine/local_machine/management_client.rs`: `set_device`, and `switch.rs`: `finish_key_change`.

The header's `sync:` commit is the `main` each function above was reread against. Code in the list that changed after it has not been rechecked.
