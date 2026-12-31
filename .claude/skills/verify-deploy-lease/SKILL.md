---
name: verify-deploy-lease
description: Model-check the per-Machine Deploy lease, its TTL, the fence every leased step passes and the driver that acquires leases in order. Use when a change touches local_machine/deploy_lease.rs, a handler's deploy_lease field or fence in machine_api/local.rs, rpc/deploy_lease.rs, ployz-client's deploy/lease.rs, or what a drive checks before it rolls out a signed spec (still_lands in drive.rs).
covers:
  - core/crates/ployz-client/src/deploy/approvals.rs: Approvals::leased, Approvals::lease
  - core/crates/ployz-client/src/deploy/lease.rs: Leases, Leases::acquire, Leases::first_copy, Leases::renew, Leases::release
  - core/crates/ployz-client/src/deploy/machine_calls.rs: update_container_placement_leased, restore_handoff_leased, prepare_volumes_leased, update_container_limits_leased, apply_uncopied
  - core/crates/ployz-client/src/deploy/planning.rs: DeployPlan::servers
  - core/crates/ployz-client/src/drive.rs: deploy, Staged, still_lands
  - core/crates/ployz-client/src/patch.rs: run
  - core/crates/ployz-core/src/patch/overlay.rs: overlay, Base::handed, Overlay::deploys
  - core/crates/ployz-core/src/rpc/deploy_lease.rs: DeployLeaseAcquired, DeployLeaseRenewed, DeployLeaseReleased, BreakDeployLeaseRequest
  - core/crates/ployzd-api/src/machine_api/local.rs: fenced
  - core/crates/ployzd-core/src/machine/local_machine/deploy_lease.rs: DeployLeases, DeployLeases::acquire, DeployLeases::renew, DeployLeases::release, DeployLeases::break_lease, DeployLeases::admit, LocalMachine::deploy_fence, admit_unleased, Touches, under
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify Deploy leases

The model in `core/crates/ployz-verify/src/deploy_lease.rs` explores every interleaving of two drivers on one Environment across three Servers, one step at a time:

- **Each Machine** grants one lease per Environment (`DeployLeases::acquire`), with a fresh `lease_id` no earlier grant had. It admits a step only when the step's lease is its current live grant (`DeployLeases::admit`, through `LocalMachine::deploy_fence`). The TTL lapses on the Machine's clock only while the holder is silent. A lapsed lease admits nothing and frees the Environment. A restart drops every lease, and an operator's break ends one.
- **Each driver** (`Leases::acquire`) takes its Machines in `MachineId` order, waits while another run holds one, and skips one it can't reach. It sends its steps under each Machine's lease, then releases. It reports a Machine done only when every step landed and the release answered `held_throughout: true` (`Leases::release`).
- **A Create** names the copy it replaces, and the Machine answers a resend from the slot it already filled.
- **A first copy** of a Managed Volume lists every candidate under its lease and needs every candidate leased (`Leases::first_copy`) and every listing answered.
- **A signed spec** is whole: the settings a person read, with their own added. Under its leases the driver lands that one change again on what runs, and refuses unless that makes the signed spec (`still_lands` in drive.rs). A value an earlier Deploy of the same staging set (`after`) counts as the driver's own, which the model leaves out: its drivers each set another setting.

Around them, drivers stall, resume, die and rerun as a new run, and lose a reply and resend. A Machine crashes and boots, an operator breaks a lease, and in a split each driver reaches one Server.

The five properties:

- **No stale step.** Every step a Machine takes comes under its sender's current live grant.
- **No false success.** A driver never reports a Machine done after another driver's step landed there during its run.
- **No dual first copy.** At most one Server holds a first copy of the Volume.
- **No setting taken back.** No copy a driver creates lacks a setting of the copy it replaces.
- **No deadlock.** Two live drivers never each wait on a lease the other holds.

The harm when one breaks: a stalled run overwrites a newer Deploy, a run reports success for a Server another run changed, a setting someone deployed silently goes, a Managed Volume gets two first copies on the two sides of a split, or two Deploys wait on each other forever.

## Run it

```
cd core && cargo test -p ployz-verify deploy_lease -- --nocapture
```

The eleven tests take about ten seconds together. The largest world, a drain beside a deploy, has about 3.5 million states. PR CI leaves `ployz-verify` out. The nightly `models` job runs them.

Green means all eleven pass:

- Six tests check the full contract, each in its own world: deploys with stalls, lost replies and breaks; deploys with driver deaths and a Machine crash; a drain of A onto C beside a deploy to A and B; two settings signed side by side; first copies under stalls and crashes; and first copies across a split. Every property holds, and every witness of the world is reached: both drivers done, a driver that waited and then finished, a stalled driver's late step refused, a down Server skipped while the others finish, a rerun that finishes, a resent Create answered from its slot, a first copy made, a first copy refused for a candidate out of reach, both settings running everywhere, and a spec signed too early refused.
- Five tests each take out one rule (`Gap`) and print the shortest run that breaks a property:
  - `NoFence`: a driver stalls, its lease lapses, and it steps anyway. This breaks "no stale step".
  - `NoHeldThroughout`: a release answers success for a lease another run took. This breaks "no false success".
  - `Unordered`: each driver acquires in its plan's order and each holds what the other waits for. This breaks "no deadlock".
  - `ReachableOnly`: each side of a split leases only the candidate it reaches and makes a first copy there. This breaks "no dual first copy".
  - `SignedAsIs`: a driver rolls out a spec signed before the other's deploy landed. This breaks "no setting taken back".

## Read a counterexample

Each line is one action in order. `Acquire`, `Step` and `Release` advance a driver. `Lapse(S)` is S's TTL running out, `Crash`, `Boot` and `Break` act on a Server, and `Stall`, `Resume`, `Die` and `Rerun` act on a driver. Confirm each step against the function the header names before you call it a bug. A step the code cannot take is a model error, so fix the model and say so. Never weaken a property to turn a run green.

## Keep the model in step

When a change alters what a grant admits, when a lease lapses, what a release answers, the order a driver acquires in, what a first copy needs, or what a driver checks a signed spec against:

1. Change the matching arm of `acquire`, `still_lands`, `step`, `release` or `driver_actions`, citing the function it copies.
2. Give a new rule a `Gap` that takes it out, and a test that expects its counterexample.
3. Change a property's text only when the design changed, and say why in the PR.

## Bounds and blind spots

Bounds: two drivers, three Servers, one Environment, one Service, one Managed Volume. Each driver gets one stall, one death and rerun, and one lost reply. One Machine crashes, and each Machine takes one break.

The model leaves these out:

- renewal timing: a live driver renews in time, and a late renewal counts as a stall;
- what a step does beyond the Service's copy and the Volume's first copy;
- a Managed Volume's move, which `volume_fence` checks;
- what each real driver does around `Leases`: a Patch's re-plan, which releases and acquires a larger set when its plan grows (`run` in ployz-client's patch.rs), the rest of a drive (drive.rs), a rule's rollout (`roll_out` in ployz's handlers/build/rollout.rs), a Volume removal and a namespace clean, and the rule runner answering `Lost` to a renew or release of another Environment's lease (`DeployLeases::granted`). The model's driver is `Leases` alone;
- a signed plan handed over with no staged Patch (`patch: None`), which skips `still_lands`, and a push leaving a Service on the image a person picked meanwhile (`leave_picked` in drive/rules.rs);
- `ApplyVersions` (`apply_uncopied`), sent before the first step with no lease or fence. It records which signed versions the running copies count under and changes no Container or Volume;
- a change sent without its Machine's lease. The model gives every step its lease; the client carries it through `Approvals::lease` and the `*_leased` calls in deploy/machine_calls.rs, as 6f99638d1c did for RestoreHandoff;
- a step with no lease. The Machine passes one from a Full caller, a person at the Server or their Device. It refuses an Operator's while another run holds a live lease on its Environment, and admits it otherwise under the Environment's step lock;
- a step still running when the next grant is asked for. The step's fence lives in its own task (`under`) until its work ends, even when its caller leaves. `DeployLeases` answers a new ask `Held` meanwhile, and a break ends the grant at once but waits for the step. So the model takes each step as one action.
