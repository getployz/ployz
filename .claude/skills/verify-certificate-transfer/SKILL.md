---
name: verify-certificate-transfer
description: Model-check one certificate transfer between two holders of a hostname (the source's check and pick in one step, the recipient's checks before asking, during the send and before keeping the bytes, oversized hints, expiry, restarts) through policy writes that arrive late or never, two pins at one revision, a clear, and role or binding changes, with the Stateright model in core/crates/ployz-verify/src/certificate_transfer.rs, which calls ployz_decide::certificate_transfer. Use when a change touches core/crates/ployz-decide/src/certificate_transfer.rs (Policy::admits, agrees, usable, remaining, transfer, chosen, withhold), facts, serves, fetches or Exchange (publish, fetch, serve, revoked) in core/crates/ployzd-core/src/certificates/peer.rs, round in certificates.rs, the pull task fetch in certificates/service/tasks.rs, Service::adopt in certificates/service.rs, or certificate_policy in core/crates/ployzd-core/src/machine/waypost/setting.rs.
covers:
  - core/crates/ployz-decide/src/certificate_transfer.rs: Offer, Policy, Policy::admits, Facts, agrees, usable, remaining, transfer, chosen, withhold
  - core/crates/ployzd-core/src/certificates/peer.rs: facts, serves, fetches, Exchange::publish, Exchange::fetch, Exchange::serve, Exchange::revoked
  - core/crates/ployzd-core/src/certificates.rs: round
  - core/crates/ployzd-core/src/certificates/service/tasks.rs: fetch
  - core/crates/ployzd-core/src/certificates/service.rs: Service::adopt
  - core/crates/ployzd-core/src/machine/waypost/setting.rs: certificate_policy
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify certificate transfer

The model in `core/crates/ployz-verify/src/certificate_transfer.rs` moves one certificate for one hostname from a source to a recipient. Every decision is the real `ployz_decide::certificate_transfer`. The model keeps only the facts each end holds:

- **Policy writes.** `PinX` is written at the source and `PinY` at the recipient without seeing it, both at revision 1 with different bindings. A `Clear` replaces `PinX` at revision 2. Each write reaches the other end late or never, and a clear waits at an end that lacks `PinX`. An end holding both pins has a conflict and resolves no policy, as `certificate_policy` does.
- **Trust.** Either end may lose and regain its role or binding (`Distrust`), up to two changes.
- **The source** publishes its offer for its own policy, short- or long-lived, fitting or too large, with or without an ACME challenge (`Exchange::publish`), or withdraws it. Hints too large to publish keep only the entries that still hold (`withhold`).
- **The recipient** asks for the hinted offer only while `transfer` allows it (`fetches`). The source answers with the bundle `chosen` picks in the same step (`serves`). Either end cuts the send once its check stops holding (`Exchange::revoked`). The recipient checks again before it adopts (`Exchange::fetch`'s final check, then `Service::adopt`'s round check).
- **Faults.** A send is interrupted, either end restarts once (the source's restart drops what it serves), and the clock ticks past a short offer's expiry.

## Properties

- **Faithful.** A recipient adopts only its own current policy's certificate, unexpired, from a trusted source. It is stated from the end's facts, not from `transfer`. When it breaks, a Server serves another writer's pin, a cleared pin, or an expired certificate for the hostname.
- **No stale challenge.** A withdrawn challenge never stays in the hints. When it breaks, peers keep answering an ACME challenge that the order behind it has withdrawn.

Three `sometimes` rows show the world is live: a pinned manual certificate is adopted, the recipient's own policy refuses an offer it was handed, and a certificate is adopted after a restart.

## Run it

```sh
cd core && cargo nextest run -p ployz-verify --all-features --locked -E 'test(/^certificate_transfer::/)'
```

Six tests take about three seconds together. Green means all six pass:

- `a_transfer_carries_only_the_recipients_current_certificate` checks the shipped decisions over 454,970 states. Both properties hold and every `sometimes` row is reached.
- Five tests each take out one rule (`Mutation`) and print the shortest run that breaks a property:
  - `RevisionOnly`: an offer at the policy's revision passes without its kind or fingerprint, so the other writer's pin at the same revision gets through. Breaks "faithful".
  - `IgnoreExpiry`: an expired offer is taken. Breaks "faithful".
  - `CheckThenPick`: the source checks the offer, then picks its current publication in a later step, which may have changed. Breaks "faithful".
  - `NoFinalCheck`: the recipient keeps the bytes without checking again. Breaks "faithful".
  - `KeepHints`: hints too large to publish keep a withdrawn challenge. Breaks "no stale challenge".

## Read a counterexample

The failure lists the actions in order, then the last state. `Write`, `Deliver` and `Distrust` change an end's facts. `Publish`, `Withdraw` and `Restart(0)` change what the source serves. `Ask`, `Serve`, `Cut`, `Interrupt` and `Adopt` move the one transfer. A test's story prints each end's resolved policy, the clock, the publication, the hints and the flight after every step. Replay each step against the function the header names before you call it a bug. A step the code cannot take is a model error.

## Keep the model in step

- A new input to `Facts`, `agrees` or `chosen`: give an end a fact that varies it, and a `Mutation` that drops it.
- A new step between the ask and adoption: add it as an action that rechecks where the code does, and make `Cut` refuse it the same way.
- A change to how `certificate_policy` resolves heads, revision or binding: change `End::policy`.
- A failure on shipped code: replay it, and if every step is real, report the bug with the commit that introduced it. Never weaken a property to turn a run green.

## Bounds and blind spots

Bounds: three writes, two trust changes, one restart, three publications, two adoptions, two clock times, one hostname.

The model leaves these out:

- the source's own refusal. Only the recipient's adoption is a property, so dropping `transfer` from `chosen` stays green: the recipient's checks still refuse the bytes. A pair handed to a peer outside the role is not checked here;
- reading the pair from disk at send time (`Installs::read`); a read that fails is a refused `Serve`;
- which holder the recipient pulls from (`plan::pull`), how long a refused holder is passed over, and the bundle's bytes and chain, which `Material::from_transfer` validates;
- the transfer budget and timeouts, taken as `Interrupt`;
- the policy binding. No two ACME rounds share a revision and a pin ignores the binding, so `Policy::admits`'s binding test (and `Service::adopt`'s against `target.binding`) is never exercised.
