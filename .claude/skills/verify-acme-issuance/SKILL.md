---
name: verify-acme-issuance
description: Model-check when holders of a hostname's role order a certificate over their local ACME accounts, the rank stagger, renewal turns, the attempt budget and backoff kept on disk across kills, the recheck before the authority validates and before adoption, exact challenge withdrawal, late or missing peer offers, partitions and the hostname leaving and coming back, with the Stateright model in core/crates/ployz-verify/src/acme_issuance.rs. Use when a change touches core/crates/ployz-decide/src/issuance.rs (ranked, begin, decide, still_owed, Attempts, settle, renewal_window, issuance_step, ATTEMPT_BUDGET) or the issuer in core/crates/ployzd-core/src/certificates/issuer.rs and issuer/ (Issuer::attempt, order, validate, attempts load and save).
covers:
  - core/crates/ployz-decide/src/issuance.rs
  - core/crates/ployzd-core/src/certificates/issuer.rs
  - core/crates/ployzd-core/src/certificates/issuer/attempts.rs
  - core/crates/ployzd-core/src/certificates/issuer/order.rs
  - core/crates/ployzd-core/src/certificates/service.rs
  - core/crates/ployzd-core/src/certificates/service/tasks.rs
sync: 968b807846e9ff3cc14904f469b2e24c833a8c40
---

# Verify ACME issuance

The model drives two holders of one hostname through the issuer's own decisions in `ployz_decide::issuance`. It does not restate them. Each pass calls `begin` on the attempt record and writes it before the order contacts the authority, as `Issuer::attempt` does. Before the authority validates and before adoption, the order calls `still_owed`, as `order` and `validate` in `issuer/order.rs` do. It withdraws exactly its own challenge: `Run`'s `Hooks` in `certificates/service/tasks.rs` send the withdrawal, and `Event::Challenge` in `service.rs` removes a challenge only for its own target. `Attempts::settle` records the outcome.

Properties are stated from facts the model keeps itself, never from the record. These facts are when a holder started wanting the hostname, every start and failure it made, and which challenges it published.

| Property | What it holds |
| --- | --- |
| rank delay | Rank 1 starts a first order only after one `issuance_step` since it began wanting the hostname. A flap that no read of the Machine saw is not a new need. |
| renewal stagger | A renewal starts inside the renewal window, with rank 0 first. |
| budget | No Machine starts more than `ATTEMPT_BUDGET` orders, kills included. |
| backoff | No start falls inside the backoff of failures recorded since the last adoption. |
| recheck | The authority validates and a Machine adopts only while the hostname is wanted and no unexpired peer certificate before its window has arrived. |
| exact challenge | An order's challenge is served until that order withdraws it. |
| progress (rescue) | With rank 0 down and the caller passing by each decision's time, rank 1 serves a certificate before the horizon. |

Two `sometimes` rows show that nothing claims the hostname. Both holders can present at once. A peer's certificate can end an order, including an offer that arrives after a partition heals.

Each `Mutation` changes one production input or step, and its test prints the shortest failing trace:

- `ReachableHolders` breaks the rank delay and the renewal stagger under a partition.
- `StaleTurn` and `AbandonKeepsTurn` break the rank delay. These are the two bugs this model found, where a stale `first_wanted` survived an unwanted pass or an abandoned order.
- `RestampWanted` breaks progress.
- `NoWriteAhead` breaks the budget.
- `MemoryRecord` breaks the backoff.
- `RoleOnlyGuard` breaks the recheck.
- `WithdrawByHost` breaks the exact challenge.

## Run

From `core/`, run one test at a time:

```sh
cargo test -p ployz-verify acme_issuance -- --test-threads=1 --nocapture
```

`the_shipped_issuer_keeps_every_property` checks every configuration and prints its state count. The fresh configuration dominates the run time. Keep its horizon, fails and turns at 3, 1 and 1, and leave kills to the single-Machine crash configurations, unless a new branch needs more.

## When the code changes

- A new input to `begin` or `still_owed`: give the model a fact that varies it, and a mutation that drops it.
- A new step between `begin` and adoption: add it as an action with the same recheck the code makes.
- A property that fails on the shipped code: read the trace, fix the code in `ployz-decide` and keep the old behaviour as a mutation.
