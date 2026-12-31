---
name: verify-region-placement
description: Model-check what a Deploy does to a Service's replicas as Servers change region, join, leave or stop taking starts, by calling the real planner. Use when a change touches ployz-client's deploy/planning.rs or planning/, PlanError::blocked_kind, or ployz-model's config/lowering.rs.
covers:
  - core/crates/ployz-client/src/deploy.rs: PlanError::blocked_kind
  - core/crates/ployz-client/src/deploy/exec/mod.rs: Switches::finished
  - core/crates/ployz-client/src/deploy/planning.rs: preview_deploy, plan_operations, assemble_plan, plan_one_service, place_service, spread_machines, eligible_machines, placement_error, configured_regions
  - core/crates/ployz-client/src/deploy/planning/placement.rs: Spread, Quota, select_replicated, plan_replicated, withdraw, remove_unused, container_fate, InPlaceUpdaters
  - core/crates/ployz-client/src/deploy/planning/volumes.rs: refuse_volume_conflicts, shared_elsewhere, reserve_shared, place, constrain_candidates, planned_volume_constraints, scope_requested
  - core/crates/ployz-core/src/rpc/container.rs: admit_placement
  - core/crates/ployz-core/src/service/eligibility.rs: Where, skips_pools, placement_eligibility
  - core/crates/ployz-model/src/config/lowering.rs: lower_snapshot, lower_placement
  - core/crates/ployz-model/src/domain/deploy.rs: DeployPreview::waits, WaitingReplicas, RegionWait, RowWait
  - core/crates/ployz-model/src/domain/placement.rs: Region::of, Pool, ReplicaRowSpec::admits
  - core/crates/ployz-model/src/domain/spec/comparison.rs: compare_specs, compare_observed
removed:
  - core/crates/ployz-store/src/deployment/history.rs
  - core/crates/ployz-store/src/deployment/mod.rs
  - core/crates/ployz-store/src/deployment/outcomes.rs
  - core/crates/ployz-store/src/deployment/record.rs
  - core/crates/ployz-store/src/rules.rs
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify region placement

The model in `core/crates/ployz-verify/src/region_placement.rs` explores every order of Deploys and changes to a small Cluster, up to a bound. Each Deploy calls the real planner, `ployz_client::deploy::preview_deploy`, with a runner's options (`block_unmountable: true`), on a `DeploySnapshot` built from the model's world. The world then takes the operations the preview returns, each as a step that completes. Each new or changed Container is made from the spec in its operation (`RegionPlacement::made_of`), not from the config, so a planner that sends the wrong image or placement leaves the world on it. `made_of` panics on a spec the model can't hold. Whether a Deploy did anything is read from its operations (`Effects::touched`), so a replacement with the same spec on the same Server counts as work. So a planner change is checked as written, with no copy to keep in step.

Three pieces are hand copies, and drift unless you keep them in step:

- `RegionPlacement::requested` builds a Service's spec as `lower_snapshot` in ployz-model `config/lowering.rs` does. Its `placement`, `regions` and `rows` come from the real `lower_placement`; the rest of the spec (`mode`'s total, image, Volumes) is the copy.
- `counts_menu` never offers counts in two regions to a Service with a Volume, as the Store refused that config at save. The planner's own `PlanError::VolumeInSeveralRegions` is never reached.
- `Verdict::advanced`, `applied`, `all_waiting` and `live` copy the Store's record of the Deploy. A Service's node is Not attempted when blocked, Deployed when the preview planned work for it, and Unchanged otherwise (`node_outcomes`). A Refusal fails the Deployment (`record` in deployment/record.rs). `all_waiting` (deployment/mod.rs) reads it as nothing applied. `live` (deployment/history.rs) names the newest Deployment whose run `record` stamped `live_at`: the runner asks for the stamp at the traffic switch, once every operation completed and there was at least one (`Switches::finished` in ployz-client `deploy/exec/mod.rs`), and `record` stamps it only when the preview left no Service waiting or refused. So a Deploy with a Wait, or with no operations, never moves Live (655bd3a61c, 1d8f9f1353, 1e839dc978); `live`'s fallback to the newest Applied Deployment that is not `all_waiting` reads only Deployments recorded before tracks_live, which the model never makes.

The Store the last two copy left main with `ployz-store` in b045754529, so the header's `removed:` lists `rules.rs` and the `deployment/` files, and both copies stay for its bring-back. Until it is back, nothing refuses counts in two regions for a Service with a Volume before the planner, so a user meets `PlanError::VolumeInSeveralRegions`, which `counts_menu` never offers.

## Run it

```
cd core && CARGO_INCREMENTAL=0 cargo test -p ployz-verify region_placement
```

About 55 s warm on four threads (`plain_holds_but_for_its_findings` alone is about 50 s), plus a few minutes to build `ployz` cold.

It is green when all ten tests pass:

- `plain_holds_but_for_its_findings`, `volume_holds_but_for_its_findings` and `shared_holds_but_for_its_findings` check every state of a scenario. Each property holds, except the ones its test names as findings, which must fail. Each outcome in `REACHED` must be reached, except the ones the test names as unreached in that scenario. Each prints its state count: about 237,400, 35,600 and 11,000.
- One test per finding replays a fixed schedule with `follow` and asserts that its last Deploy breaks the property. It prints the schedule as a story.
- `nothing_applied_needs_the_partial_wait` sets `Broken::all_waiting_needs_unattempted`, the Store's `all_waiting` before R5's fix in 2e3364db24, and expects "a Deploy that changed nothing on the Servers and left a Wait reads nothing applied and does not move Live" to fail.

A finding that gets fixed turns its scenario's `holds` test red, because the property now holds, as long as it was that property's last counterexample in the scenario. Take it out of that test's findings, and turn its schedule test into one that asserts the property holds on that path.

The allowance is per property and scenario, so a second bug that breaks a property already listed as a finding in that scenario stays green there. No scenario lists "a Wait names only regions still short" or the shortfall property, so both are a full gate. Plain lists "old version counted" and "repeat is a no-op", so a planner that restarts replicas needlessly or sends a stale spec shows only in Volume and Shared. Keep a finding's property as narrow as its cause: "a Service waits only while a region it names is short" is split from "a Wait names only regions still short" for that reason.

## The world

Three Servers: `one` (fsn), `two` (syd) and `three` (no region label, so in default), all taking new starts. Three regions: fsn, syd and default. A Server's region is its `region` label, or default with none (`Region::of`), and taking new starts is `accepts_services`. `Label::None` is default, for a Server and for the Environment alike. A replica already running on a Server that takes no new starts keeps running.

Three scenarios, each started by one Deploy of its start config:

- `Plain`: `api` alone, counted `{"fsn":1,"syd":1}`, with the Environment in default.
- `Volume`: `api` mounts the provisioned Volume `data`, whose writer copy is on `one`. One count, 1, in the Environment's region fsn.
- `Shared`: `api` and `worker` both mount `data` on `one`. One count of 1 each, in fsn.

Between Deploys, any of these changes, each costing one from the path's budget (4 in Plain and Volume, 3 in Shared):

- `Repool(server)` puts a Server in the pool `boat` or takes it out (its `pool` label, `Pool::of`), in Plain only.
- `Relabel(server, label)`, `Add(server)` (joins with no region, taking new starts), `Remove(server)` (its Containers go with it; never `one` when it holds `data`), and `ToggleAccepts(server)`.
- `Counts(service, replicas)` from `counts_menu`: 1 or 2, `Pooled(1)` in Plain (one Replica Row `[{"pool":"boat","count":1}]` in the Environment's region), or counts by region up to `{"fsn":2,"syd":1}` and `{"fsn":1,"syd":2}`, in one region only for a Service with a Volume.
- `Region(label)`, the Environment's region, and `Bump(service)`, a new image version (once).

`Deploy` is offered in every state and costs nothing.

## Properties

Each property is a sentence about one Deploy, judged from the world before and after it (`Verdict::judge`).

- "with no config change and no Server gone, a Deploy removes a running replica only past the counts, from a Server that takes no new starts, or as a spare whose waiting region starts its own". Harm: a healthy replica goes though the user changed nothing. The allowed removals are the documented ones. A replica past the counts goes. One on a Server that takes no services moves at the next Deploy (servers/manage-servers.md). A replica moves when another starts in its region (regions.md, "spreads ... as usual"). A spare, outside the counts or past its own region's count, goes once a region short of its count starts one (regions.md).
- "after a Deploy, a Service it does not refuse runs no more replicas than its counts add up to". Harm: a smaller count isn't carried out.
- "while another region waits, a region whose count is met on Servers that take new starts starts nothing new when only labels or new Servers changed". Harm: a relabel starts replicas nobody asked for. The scope is R5's own: "start nothing new in a region whose count is met while another waits". With nothing waiting, a new Server in a region takes a replica as main's spread always did.
- "a Wait names only regions still short of their count". Harm: the user is told to fix a region that is fine. The regions a Wait names are those in its error's `details.regions` (`RegionUnmatched`, on a whole or a partial Wait) and its partial counts. A region is short while fewer replicas run there on the config's spec than its count, counting a replica on a Server that takes no new starts (R5's S2 ruling). A Wait about a Volume outside the region names the region in its `details.region`. This property fails when a Wait names an uncounted region, or names a met region while any counted region is short. Shortfall is computed from the config and the world after the Deploy (`Verdict::short`), not from what the Wait names, so a Wait that names only the healthy region while another is short fails here.
- "after a Deploy, a Service short of its counts waits, and a Wait about regions names each region still short". Harm: a Deploy reads as done, or points the user at the wrong region, while a region the world can fill stays short. Every counted region short after the Deploy must be in the Wait's named regions, so a Deploy that succeeds with no Wait leaves every region at its count. One whole Wait names what to fix in place of a region and is exempt: `volume_server_takes_no_services`, and only while it is true in the world (`Verdict::waits_on_the_writer`: the Service mounts the Volume, and `one` is present and takes no services). Any other reason, including one the model does not know, must name each short region, so a planner that gives the wrong remedy fails here. Not checked on a refused Service.
- "a Service waits only while a region it names is short of its count". Harm: a Wait that no change to the world clears, on a Service already running its counts. Fails when a Wait names a met region and no counted region is short, which is #4382's shape and nothing wider.
- "a Deploy that changed nothing on the Servers and left a Wait reads nothing applied and does not move Live". Harm: Live names a config the Servers don't run.
- "a Service waits only while a Server or label it needs is missing". Harm: a Wait that no Server or label can clear (`RegionPlacement::can_run`). A planner error that fails the whole Deploy also breaks it when every Service has what it needs, so a Wait that turns into a failed Deploy once the Server or label is back is caught. Each region the config keeps it in needs a present Server there that takes new starts. A Service with the Volume also needs `one` to take new starts and be in its one configured region.
- "a Refusal clears only with a config change". Harm: a Refusal tells the user to change the config when relabelling would do, and the opposite.
- "a Service is refused only when it shares the Volume with one whose configured regions can never meet its own" (`Config::meet`). Harm: a Service that could run is refused.
- "a Service with a Volume runs only on the Volume writer's Server".
- "a Deploy never leaves a Service fewer running replicas, unless a count went down or a Server went away".
- "a Deploy that leaves replicas on the old version says how many". Harm: replicas run an old release while the Deploy reads as done. Not checked on a refused Service.
- "a Deploy repeated with nothing changed changes nothing on the Servers". Harm: a Deploy is not a fixed point. Any start, replacement, update in place or removal breaks it, including a restart on the same spec.
- "a Deploy starts no copy on a pooled Server but a row's that names its pool". Harm: a Server kept for one workload runs another.
- "a Deploy starts a pooled row's copies only on the pooled Servers of its region". Harm: a row's replicas land on Servers it didn't pick.
- "with only pools changed, a Deploy removes no copy of a Service while a row of it waits". Harm: taking a Server out of a pool stops a running replica before its row has anywhere to go.

A pooled Server counts toward no region of a Service whose pool rule it fails, and a pooled row's Server must be pooled (`in_pool`), so the older properties judge a row only by the Servers it may run on.

The `sometimes` rows in `REACHED` show the model reaches what it claims to check: a partial wait, a whole wait, a Refusal, a spare kept for a waiting region, a Deploy held back from Live, a whole Deploy the planner refuses, a Wait that counts a replica on the old version, and a pooled row that waits for a Server of its pool (Plain only).

## Findings

The shipped planner breaks six properties. Each has a schedule test, and its scenario's `holds` test lists the property.

1. **A relabel removes a spare its region still waits for** (#4368, `a_relabel_removes_a_spare_its_region_still_waits_for`). `one` (fsn) stops taking new starts. `two` loses its syd label, so syd waits and `two`'s replica stands in for it. `three` is labelled fsn. The Deploy starts api on `three` and removes `two`'s replica, while syd still waits and `one`'s replica, on a Server that takes no services, stays. The planner's holder-first pass sees only Servers that take new starts, and `Spread::hold` runs after the new start is chosen.
2. **A whole Wait counts no replica on the old version** (#4369, `a_whole_wait_counts_no_replica_on_the_old_version`). `one` and `two` lose their labels and api moves to v2. The Deploy reads "api waits: no Server in fsn or syd" with no count of the two v1 replicas still running. `plan_one_service` returns `RegionUnmatched` in place of the counts `Spread::hold` computed when no region starts and nothing is planned. The model finds the same gap wherever a Service waits whole: one count in an Environment region with no Server, or a Volume outside the region.
3. **A whole Wait keeps the surplus of a smaller count** (new, `a_whole_wait_keeps_the_surplus_of_a_smaller_count`). api runs 2 replicas. Its count goes to 1, the Environment's region to fsn, and `one` loses its label. The Deploy reads "api waits: no Server in fsn" and both replicas keep running. With one count, `spread_machines` fails on `eligible_machines` before `withdraw` can run. The Volume scenarios reach it too, through a Volume outside the Service's region. This is the one-count form of the R5 ruling that the surplus is removed in every case.
4. **A kept spare is updated by the next Deploy** (new, `a_kept_spare_is_updated_by_the_next_deploy`). api counted `{"fsn":1,"syd":2}` runs one fsn and two syd replicas. `one` is relabelled syd and the counts go to `{"fsn":1,"syd":1}`. The Deploy removes the syd surplus and keeps `one`'s replica as fsn's spare, without its new placement. The next Deploy, with nothing changed, updates that spare in place. `Spread::hold` keeps a spare as it is, and the next Deploy picks it as a syd replica.
5. **Relabelling the Volume's Server moves the Refusal** (new, `relabelling_the_volume_server_moves_the_refusal`). api counted in syd and worker in fsn share `data` on `one` (fsn), so api is refused. Relabelling `one` syd, with no config change, deploys api and refuses worker instead. The two configs can never meet, so one of them is always refused, but which one follows the Volume Server's label. That contradicts `BlockedKind::Refusal`'s own doc ("only a config change deploys it").

6. **A Service waits on a region its running replica already meets** (new, `a_one_count_waits_on_a_region_its_replica_meets`). In Volume, api runs its one count in fsn on `one`, which holds `data`. `one` stops taking new starts. The Deploy reads "api waits: one takes no services", naming fsn, while fsn's replica runs up to date. Counted `{"fsn":1}`, the same world plans nothing. One count goes through `eligible_machines`, which drops `one`, before `Spread::hold` could keep the replica. Plain reaches it with one count in syd and `two` declining. Shared reaches it with counts by region too, through the shared Volume's reservation.

A seventh gap, a Service with one count and no Environment region whose every Server takes no services failing the whole Deploy, went with Any region (#4774): every Environment is in a region, so that case is a `RegionUnmatched` Wait. `PLAN_FAILS` is now reached only in Plain, with every Server removed, and Volume lists it as unreached.

## Read a counterexample

A `holds` test prints each failing property with the actions of a path to it. That path is the checker's own discovery, which is not the shortest. To read it, replay the actions in a scratch test with `follow`. It prints the start world, then each step with what the Deploy planned or left waiting, the world after it, and the properties it broke:

```rust
#[test]
fn scratch() {
    crate::harness::follow(
        RegionPlacement::new(Scenario::Plain, 4),
        &[Action::ToggleAccepts(0), Action::Relabel(1, Label::None), Action::Relabel(2, Label::Fsn), Action::Deploy],
    );
}
```

For the shortest path in BFS order, use `crate::harness::first_break(model, PROPERTY, |_| true, true)`. It runs on one thread, about a minute on Plain. Delete the scratch test after.

These Stateright paths can't go through `/statechart`, which runs TLA+ specs only. The `story` is their plain-words form.

## Real bug or model error

A counterexample is a lead. Check each step of the story against the planner and the docs before calling it a bug. These model errors were found and fixed while the model was built:

- A replica past its own region's count after a relabel is a spare by regions.md's definition. The first version counted only replicas outside the counted regions, and flagged a documented removal.
- A Service with one count in the Environment's region has every Server of that region in it, so moving one of its replicas to a new Server there is a move. The first version compared labels, and flagged main's spread.
- A replica on a Server that takes no services doesn't meet its region's count, because the next Deploy moves it (manage-servers.md). The first version counted it as met.
- A Container's spec records its Volumes scoped to the Namespace, and the planner compares against a scoped spec (`scope_requested`). The first version compared unscoped specs, and read every Volume replica as outdated.

When each step matches the code and the docs, it is a finding. Report it in the code's words with the schedule. Keep the property, and add the schedule as a test.

## A break that stays green

The planner pins a Volume's Service to the writer in two places: `constrain_candidates` in `plan_one_service`, and `VolumePlan::place`. Removing one leaves the other, and "a Service with a Volume runs only on the Volume writer's Server" holds. Break both to see it fail.

## Proof that the properties can fail

Each property that holds on the shipped code was seen failing on a scratch change to the real planner, which was then reverted:

| Scratch change | Fails |
| --- | --- |
| `Spread::hold` keeps no Container in a waiting region's place (drop `kept.extend(in_its_place ...)`) | "never fewer running replicas" (Plain, Volume), "with only pools changed" (Plain), the label-change removal property (Volume) |
| `Spread::hold` names every waiting region (`if settled < share.count` to `if true`) | "a Wait names only regions still short" |
| `select_replicated` loses its holder-first round (`holders` always `&[false]`) | the met-region property |
| `PlanError::blocked_kind` returns Refusal for every error | "refused only when ... can never meet" |
| `Spread::wait_for` puts every counted region in `waiting` | "waits only while a Server or label it needs is missing" |
| Both Volume pins removed (above) | "runs only on the Volume writer's Server" |
| R5's S2 bug restored: `plan_one_service`'s whole Wait names every away region (drop `.filter(\|away\| regions.contains_key(&away.region))`) | "a Wait names only regions still short" (Plain) |
| A replacement sends the old Container's spec (`spec: old.as_observation().resolved_spec.clone()`) | "repeat is a no-op" (Volume, Shared), as the next Deploy replaces again |
| `container_fate` replaces an up-to-date Container (`SpecChange::UpToDate => ContainerFate::Replace`) | "repeat is a no-op" (Volume, Shared) |
| `spread_machines` fails the Deploy for one count of 2 | "waits only on the world" (Plain) |
| A whole Wait with a met and a short region names only the met one (`plan_one_service`'s filter keeps the away regions not in `regions`) | "a Wait names only regions still short" and the shortfall property (Plain) |
| `plan_one_service` returns an empty plan for one count of 2 with a constraint and 2 running | the shortfall property (Plain), as fsn stays at 1 of 2 with no Wait |
| `outside_region` returns `VolumeServerTakesNoServices` in place of `VolumeOutsideRegion`, while `one` takes services | the shortfall property (Volume) |
| `shared_elsewhere` refuses whenever the Volume is outside the Service's region, with no sharer kept elsewhere (drop `&& plan.kept_elsewhere(name, region)`) | "refused only when ... can never meet" (Shared), "a Refusal clears only with a config change" (Volume) |
| `InPlaceUpdaters::recounts` is true for every kept replica on a Server that can take a count in place | "repeat is a no-op" (Volume, Shared) |
| No Service skips pooled Servers (`skips_pools` returns false) | "starts no copy on a pooled Server but a row's" (Plain) |
| `ReplicaRowSpec::admits` ignores the pool | "starts a pooled row's copies only on the pooled Servers" and the shortfall property (Plain) |
| `Broken::all_waiting_needs_unattempted` in the model | "reads nothing applied and does not move Live" |

The other six fail on the shipped code. The stale-spec break also fails the shortfall property in every scenario, since a replacement left on the old version leaves its region short.

## Keep the model in step

When a change alters region placement on purpose:

1. Run the model. A planner change needs nothing else unless a property's meaning changed.
2. If the change alters lowering or the Store's record of a Deploy, change the copy in the same PR, citing the function.
3. If it fixes a finding, update the `holds` test and the finding's schedule test as above, and say so in the PR body.
4. Narrow a property only when the code is right and the property was wrong about the documented design. Cite the doc or ruling in the property's comment.
5. Move the header's `sync:` forward only after you confirmed each covered function still reads as the model says.

## Bounds and blind spots

Bounds: three Servers, two regions plus none, one pool and at most one row (with only a pool, never labels or `without`), up to two Services, counts up to 2 in a region and 3 in all, one Volume with its writer fixed on `one`, one version bump per Service, and 4 changes (3 in Shared) per path. A bug that needs more of any of these is invisible.

Out of scope: execution failures, health checks and rollbacks (every operation completes); Bridge endpoint capacity (unbounded) and host ports (none); Global Services; dependencies between Services; a Server that doesn't answer or is Down; Drains; Volume moves; a Volume a Deploy fills from a snapshot or a backup (`birth`); Services only tidied (`PlanOptions::tidied`, which removes the replaced copies a Deploy that failed left, and here none fails) or started again after every Server that ran them stopped answering (`PlanOptions::returning`); a Server too old to record a new count, placement or limits in place (every Server advertises those capabilities); a Deploy by name; Interactive (non-runner) previews; an Ingress or hostname; the CLI and dashboard wording of a Wait. A green model says nothing about them.

## Coverage

The model calls these as they are, so a change to them is checked as written. Reread them when a diff touches them, to see whether a property's meaning moved:

- `core/crates/ployz-client/src/deploy/planning.rs`: `preview_deploy`, `plan_operations`, `assemble_plan` (the errors it blocks), `plan_one_service`, `place_service`, `spread_machines`, `eligible_machines`, `placement_error`, `configured_regions`.
- `core/crates/ployz-client/src/deploy/planning/placement.rs`: `Spread` (`of`, `wait_for`, `hold`, `standing`, `replicas`, `supplied`), `Quota`, `select_replicated`, `plan_replicated`, `withdraw`, `remove_unused`, `container_fate`, `InPlaceUpdaters` (which kept replicas change in place, a new count included; a new capability it reads must be added to `RegionPlacement::snapshot`).
- `core/crates/ployz-client/src/deploy/planning/volumes.rs`: `refuse_volume_conflicts`, `shared_elsewhere`, `reserve_shared`, `place`, `constrain_candidates`, `planned_volume_constraints`.
- `core/crates/ployz-client/src/deploy.rs`: `PlanError::blocked_kind`.
- `core/crates/ployz-model/src/domain/deploy.rs`: `DeployPreview::waits`, `WaitingReplicas`, `RegionWait`, `RowWait`.
- `core/crates/ployz-model/src/domain/placement.rs`: `Region::of`, `Pool`, `ReplicaRowSpec::admits`.
- `core/crates/ployz-core/src/service/eligibility.rs`: `Where`, `skips_pools` and `placement_eligibility` (rows, regions, and the pooled-Server skip).
- `core/crates/ployz-core/src/rpc/container.rs`: `admit_placement`.
- `core/crates/ployz-model/src/domain/spec/comparison.rs`: `compare_specs` (the model's own count of old replicas calls it too) and `compare_observed`.

These the model copies, and they drift unless you keep them in step:

- `core/crates/ployz-client/src/deploy/planning/volumes.rs`: `scope_requested` (`scoped`).
- `core/crates/ployz-model/src/config/lowering.rs`: `lower_snapshot`'s `mode` total and the rest of the spec around `lower_placement`, which the model calls (`RegionPlacement::requested`).
- `core/crates/ployz-client/src/deploy/exec/mod.rs`: `Switches::finished`, which asks for the `live_at` stamp only once every operation completed and there was one (`Verdict::live`).

The header's `sync:` commit is the `main` this model was last checked against, with R4 (#4360), R5 (#4334), R6 (#4374), pooled rows (9382c70746) and Live at the traffic switch (655bd3a61c) in it. R6 changed only the wording and details of shared-Volume Refusals (`VolumeInOtherRegion` folded into `VolumeSharedAcrossRegions` with a `SharedHome`), which the model reads by `BlockedKind` alone. Code in the lists above that changed after it has not been rechecked.
