---
name: verify-sign-in-store
description: Model-check this device's Cloud sign-in file, cloud.json, against two `ployz login` processes, another Cloud command's `signed_in`, `ployz logout` and the browser approving, denying or letting a code lapse, each stepping between any two of the others' reads and writes, with the model in core/crates/ployz-verify/src/sign_in_store.rs. Use when a change touches core/crates/ployz-client/src/cloud/login.rs (CredentialStore's load, replaceable, save, clear and set_organization; signed_in, start, wait, logout, request_code, poll_once, poll, finish, session, forget) or core/crates/ployz-client/src/cloud/login/wire.rs (DeviceTokenError), core/crates/ployz/src/handlers/login.rs (login and logout), core/crates/ployz-client/src/atomic_file.rs (replace), signed_in's callers in core/crates/ployz-client/src/cloud/account/credential.rs (credential), core/crates/ployz/src/handlers/login/agent.rs and core/crates/ployz/src/handlers/key.rs (person), or device authorization in dashboard/src/modules/identity/auth.server.ts.
covers:
  - core/crates/ployz-client/src/atomic_file.rs: replace
  - core/crates/ployz-client/src/cloud/account/credential.rs: credential
  - core/crates/ployz-client/src/cloud/account/org.rs: use_organization, new_organization
  - core/crates/ployz-client/src/cloud/login.rs: CredentialStore, CredentialStore::load, CredentialStore::stored_sign_in, CredentialStore::replaceable, CredentialStore::save, CredentialStore::clear, CredentialStore::set_organization, signed_in, start, wait, logout, request_code, poll_once, poll, finish, session, forget
  - core/crates/ployz-client/src/cloud/login/wire.rs: DeviceTokenError, DeviceTokenError::from_wire
  - core/crates/ployz-client/src/failure.rs
  - core/crates/ployz/src/handlers/key.rs: person
  - core/crates/ployz/src/handlers/key/login.rs: trust_this_device
  - core/crates/ployz/src/handlers/login.rs: login, announce, logout
  - core/crates/ployz/src/handlers/login/agent.rs: logout
  - dashboard/pnpm-lock.yaml
  - dashboard/src/modules/identity/auth.server.ts
removed:
  - core/crates/ployz/src/handlers/login/agent.rs: login
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify the Cloud sign-in store

The model in `core/crates/ployz-verify/src/sign_in_store.rs` explores every interleaving of the processes that read and write `cloud.json`, which holds either a pending device code or the CLI session a browser approved. A bare `:n` below is a line of the file named just before it in the same parentheses, and otherwise of `core/crates/ployz-client/src/cloud/login.rs`. Every other path is written in full from the repo root, except the better-auth paths, which are inside its npm package (Cloud's side).

## What the model copies

**The processes.** Each one is its own `ployz` process, so one can step between any two of another's file operations. No lock covers them.
- **Two `ployz login` processes**, slots Login A and Login B. Without `--json`, `ployz login` waits (`core/crates/ployz/src/handlers/login.rs:86`). It runs `start` (`:467-504`), called at `core/crates/ployz/src/handlers/login.rs:89`, then `wait` (`:511-524`), called at `core/crates/ployz/src/handlers/login.rs:106`.
- **One other Cloud command**, slot Command. With no pasted token, `credential` in `core/crates/ployz-client/src/cloud/account/credential.rs` calls `signed_in`; `ployz login --agent` and `ployz logout --agent` (`login` and `logout` in `core/crates/ployz/src/handlers/login/agent.rs`) and `person` in `core/crates/ployz/src/handlers/key.rs` call it too. `signed_in` (`:439-450`) loads the file, returns a SignedIn, and polls a Pending once with `poll_once` (`:445`), which can finish or forget it.
- **One `ployz logout`**, slot Logout (`:547-597`).
- **The browser**, a signed-in member at `/device`, approves or denies a code. **The clock** lets a code lapse.

Each process runs once and ends. Running the same command again is a new process, which the model gives a slot of its own (Bounds).

**Every writer of `cloud.json`, and every caller that forgets it.**

| Writer | Line | Reached from | In the model |
|---|---|---|---|
| `request_code`'s save of a Pending | `:631` | `start`'s fall-through (`:503`) and its resume branch on Denied or Expired (`:495-497`) | `Pc::Requesting`, one step with its POST |
| `start`'s refresh of a stored SignedIn | `:484` | `start`, after get-session honours the token (`:477-486`) | `Pc::Refreshing` |
| `finish`'s save of a SignedIn | `:702` | `wait` (`:517`), and `poll_once` (`:639-650`) from `start`'s resume branch (`:489`) and from `signed_in` (`:445`) | `Pc::Finishing` |
| `set_organization`'s save of a SignedIn | `:411` | `ployz org use` and `ployz org new` (`use_organization` and `new_organization` in `core/crates/ployz-client/src/cloud/account/org.rs`) | left out (Bounds) |
| `logout`'s `clear` of no or an unreadable file | `:549-551` | `logout` | `Pc::Clearing(File::Absent)` and `Pc::Clearing(File::Unreadable)` |
| `logout`'s `clear` after a Pending or a SignedIn | `:595` | `logout` | `Pc::Clearing` |
| `forget`'s `clear` | `:736-739` | `wait` on Denied or Expired (`:520-521`), `poll_once` on either (`:647-648`) | `Pc::Forgetting` |

`save` hands the file to `atomic_file::replace` (`:380-385`), which writes a `NamedTempFile` in the same directory and renames it over the file with `persist` (`core/crates/ployz-client/src/atomic_file.rs:62-71`), so a reader sees the old file or the new one, never a partial one. `clear` is a bare `remove_file` that ignores NotFound (`:387-392`). It reads nothing, so it removes whatever the file holds at that moment, and the model's `forget` records no read on the code as it is (`forget_reads_nothing`).

**The reads.** `load` (`:342-355`) returns `Ok(None)` for no file and `Corrupt` for a file that is not a `Stored`. `replaceable` (`:373-378`) reads Corrupt as none. `start` and `logout` read through `replaceable`, and `signed_in` through `load`, so a Command fails on an unreadable file (`:440`) where a login starts over. `stored_sign_in` (`:363-370`), `organization` (`:416-421`) and `cloud` (`:424-429`) read through `load` too, and never write or poll: `stored_sign_in` names the credential a `ployz mcp` call reports to Cloud (`credential` in `core/crates/ployz/src/agent_call/cli.rs`). The model leaves them out, since a read that writes nothing changes no file.

**Cloud's side.** Cloud answers the device-code flow with better-auth's device authorization plugin. The dashboard wires it at `dashboard/src/modules/identity/auth.server.ts:292-302`, setting only `verificationUri` and `validateClient` (`dashboard/src/modules/identity/auth.server.ts:293-296`), so better-auth's defaults hold: a code expires in 30 minutes and the poll interval is 5 s. Beside it, `deviceGrantSigned` (`dashboard/src/modules/identity/auth.server.ts:276-288`) rewrites only a granted token reply, into the signed session token that `bearer({ requireSignature: true })` takes (`dashboard/src/modules/identity/auth.server.ts:300`). It passes every error answer through as better-auth sent it, so the answers below hold. The plugin is the npm package `better-auth@1.7.16`, pinned at `dashboard/pnpm-lock.yaml:4543`. To read its lines, fetch it into an empty directory and open `package/dist`:

```
mkdir /tmp/better-auth && cd /tmp/better-auth && npm pack better-auth@1.7.16 && tar xzf better-auth-1.7.16.tgz
```

Inside that package:
- `better-auth@1.7.16/dist/plugins/device-authorization/index.mjs:20-21` sets those defaults.
- `better-auth@1.7.16/dist/plugins/device-authorization/routes.mjs` answers the token poll in `redeemDeviceCode`, which starts at `better-auth@1.7.16/dist/plugins/device-authorization/routes.mjs:290`. In that function, by line of that file:
  - `:291-297` looks the row up, and `:298-299` answers `invalid_grant` when there is none;
  - `:303-307` answers `slow_down` when the row's `lastPolledAt` is less than the interval ago, before `:315` sets `lastPolledAt`, so a `slow_down` leaves it unchanged;
  - `:317-328` deletes an expired row and answers `expired_token`;
  - `:330-331` answers `authorization_pending`;
  - `:334-345` deletes a denied row and answers `access_denied`;
  - `:357` consumes an approved row (`consumeOne`), and `:371-372` answers `invalid_grant` if another request consumed it first;
  - `:456` opens a session for the token (`createSession`).
- `better-auth@1.7.16/dist/db/internal-adapter.mjs:23` gives a session 604800 s, 7 days, unless `session.expiresIn` is set. The dashboard's `session` option sets only `additionalFields` (`dashboard/src/modules/identity/auth.server.ts:508-510`).

So the first token request for an approved code spends it, and every later request finds no row and gets `invalid_grant`. `dashboard/src/modules/identity/auth.server.postgres.test.ts:268-269` pins that answer. `poll` reads `invalid_grant` and `expired_token` alike as Expired (`:674-683`): `DeviceTokenError::from_wire` maps both to `Expired` (`core/crates/ployz-client/src/cloud/login/wire.rs:42`, the comment at `core/crates/ployz-client/src/cloud/login/wire.rs:33`), and `poll` answers that `Poll::Expired` (`:679`).

The model keeps the cases apart in `Grant` and `Answer`:
- **Spent** (`Grant::Spent`, `Answer::Spent`): the code was approved and another poll took its token. This is the finding's case.
- **Lapsed** (`Grant::Lapsed`, `Answer::Lapsed`): the code really expired. `poll` checks the client's own clock first and answers Expired without asking Cloud (`:653-654`). The model takes that check as the expiry; Cloud's `expired_token` (`better-auth@1.7.16/dist/plugins/device-authorization/routes.mjs:325-328`) gives the same answer.
- **Swept** (`Grant::Swept`, `Answer::Swept`): `access_denied` deleted the row, and a later poll gets `invalid_grant`.

`Grant::Spent { ended }` says whether a logout signed the token's session out at Cloud. `State::honoured` reads it.

**The finding.** Two `ployz login` processes wait on one code. A's `start` finds no file and saves Pending(c0). B's `start` reads it, polls once, gets `authorization_pending`, and waits too (`:488-494`). The browser approves. A's poll gets the token, and `finish` saves SignedIn(c0). B's next poll gets `invalid_grant` for the spent code, `poll` reads it as Expired (`:679`), and B's `forget` removes the file (`:521`, `:736-739`). A printed "Signed in to …", B printed "the sign-in code expired before it was approved" (`:71`), and `cloud.json` is gone while Cloud still honours A's session.

The property that breaks is `APPROVED_SIGN_IN_KEPT`: "once a process returned a sign-in Cloud still honours, cloud.json holds a SignedIn until a logout steps". `State::kept` marks every code whose token a process returned signed in since the last logout step, and the property asks for a SignedIn while any of those tokens is still honoured. A logout's read and its clear both reset it, because a logout means to remove the file. Watching only the last returned token would miss a live sign-in: in `a_stale_refresh_does_not_hide_a_live_sign_in`, with three logins, B signs in with c1, and C's stale refresh saves and returns c0, which a logout already ended. c1 is orphaned from that save on, but the property sees it only once a Command's `forget` removes the file, since until then the file holds a SignedIn (What the fix keeps).

The same broken state has four more routes, each with its own test:
- **A slow code request** (`a_slow_code_request_overwrites_an_approved_sign_in`). B's `start` reads the file before A saves, and B's POST to `/api/auth/device/code` outlasts A's approval, poll and save. B's `request_code` then saves its new Pending over A's SignedIn (`:631`).
- **The resume branch** (`a_late_resume_replaces_an_approved_sign_in`). B's `start` reads Pending(c0) before A saves, and its one poll lands after A's poll spent c0. B's `forget` removes A's SignedIn (`:648`), and its `request_code` saves a new Pending (`:496`).
- **Another Cloud command forgets** (`a_cloud_command_forgets_an_approved_sign_in`). Its `signed_in` loads Pending(c0) before A saves, and its one poll gets `invalid_grant` afterwards. Its `forget` removes the SignedIn (`:445`, `:648`).
- **Another Cloud command finishes, and the waiter forgets** (`a_waiter_forgets_a_sign_in_a_cloud_command_finished`). The Command's `signed_in` loads Pending(c0), and its one poll gets the token, so its `finish` saves SignedIn(c0) (`:445`, `:645`, `:687-704`). A's next poll gets `invalid_grant` for the code the Command spent, and A's `forget` removes the Command's sign-in (`:521`, `:736-739`). A prints "the sign-in code expired before it was approved".

**The timing condition.** The finding needs the loser's `clear` to land after the winner's save. The loser can poll before that save, get `invalid_grant` while the file still holds the Pending, and still clear after it, since `forget` runs after the poll returns. Each waiter sleeps its interval before each poll (`:515`); the interval starts as Cloud's reply floored at one second (`:629`), 5 s by better-auth's default. better-auth keeps one `lastPolledAt` per code and answers `slow_down` to a poll less than the interval after it, without moving it (`better-auth@1.7.16/dist/plugins/device-authorization/routes.mjs:303-315`). `wait` adds 5 s to its sleep on each `slow_down` (`:518`), and `poll_once` treats `slow_down` as still waiting (`:646`). So two waiters on one code take turns: the one whose poll lands inside the other's 5 s window backs off, and the other gets the token. On a real CLI against a local Cloud, every trial lost the file, and which terminal won depended on when B joined (#3847, Live lanes). The model has no clock, so it explores every order and says nothing about how often each happens.

**What a user sees when the finding happens.**
- **Terminal A** prints "Open <url> and confirm the code <code>." and "Waiting for approval... " (`core/crates/ployz/src/handlers/login.rs:105`, `:126-135`), then "Signed in to <cloud> as <email> in Organization <slug>." (`core/crates/ployz/src/handlers/login.rs:106`, `:109-112`).
- **Terminal B** prints the same code with no browser opened, since it resumed (`core/crates/ployz/src/handlers/login.rs:131-132`). It then fails with "the sign-in code expired before it was approved" (`:71`), with `next: ployz login` (`impl From<LoginError> for Failure` in `core/crates/ployz-client/src/failure.rs`).
- **The next Cloud command** with no `cloud.json` and no pasted token gets `SignedOut`, "Not signed in to Cloud." (`:69`, `:441`), with `next: ployz login` (`impl From<LoginError> for Failure` in `core/crates/ployz-client/src/failure.rs`).
- **Cloud still holds the winner's session.** The token's `createSession` (`better-auth@1.7.16/dist/plugins/device-authorization/routes.mjs:456`) opened it, and no step ended it. The token was only in the file the loser removed. `ployz logout` then finds no file, clears nothing and prints "Not signed in." (`:548-551`, `core/crates/ployz/src/handlers/login.rs:182`), so it cannot revoke the session. The session ends in one of two ways:
  - **It lapses 7 days after it opened**, since nobody holds the token to use it (`better-auth@1.7.16/dist/db/internal-adapter.mjs:23`, `dashboard/src/modules/identity/auth.server.ts:508-510`).
  - **`ployz account session rm <id>` from a new sign-in**, the same computer's included. `ployz account session ls` lists the caller's sessions (`listAccountSessions`), so an orphan is told apart from the current one by its `this_device` mark.

  Account → Sessions signs it out too.

## Run it

```
cd core && cargo nextest run -p ployz-verify sign_in_store --no-capture
```

Expected: `19 tests run: 19 passed`. `current_code_breaks_only_the_finding` prints `as is: 114773 states`, and `the_fix_keeps_an_approved_sign_in` prints `fixed: 92647 states`. Each story prints under its test's name. A warm run takes about 2 s of nextest time. PR CI leaves `ployz-verify` out (`.github/workflows/ci.yml:237`). The `models` job in `.github/workflows/main.yml` runs it nightly and on a manual run, within a 30-minute limit, so a red model shows there, not on the PR.

Read the tests in four groups.
- **The finding, on the code as it is.**
  - `current_code_lets_a_losing_waiter_forget_an_approved_sign_in` replays the finding's nine actions with `follow`, asserts each move and the end state, and then asks the checker for its first path to that same state (`breaks_where`). The checker keeps one path to each state, the first in BFS order, and a shorter path reaches this one: B requests c0, and A's `start` resumes it after the approval and gets the token with its one poll. So the replay shows the finding's own schedule, and the second check shows the checker discovers its end state.
  - `a_slow_code_request_overwrites_an_approved_sign_in`, `a_late_resume_replaces_an_approved_sign_in`, `a_cloud_command_forgets_an_approved_sign_in` and `a_waiter_forgets_a_sign_in_a_cloud_command_finished` each keep to paths whose last step is the route's breaking step, taken from a state where `approved_kept` held and the file held a SignedIn.
  - `a_stale_refresh_does_not_hide_a_live_sign_in` replays the 17-action, three-login schedule above with `follow`, and checks that `approved_kept` is false at its end.
  - `current_code_breaks_only_the_finding` expects `APPROVED_SIGN_IN_KEPT` to break, `NO_TORN_READ` to hold, and every `COVERAGE` row that `on` keeps for the code as it is to be reached.
- **The code's guard, and what `clear` reads.** `save_writes_a_temp_file_and_renames_it` sets `save_tears`, and expects `NO_TORN_READ` to break: a `start` reads the half-written file as none. `forget_reads_nothing` replays a `forget` that removes the file while B's save of Pending(c1) is half-written, and expects no torn read.
- **The fix.**
  - `the_fix_keeps_an_approved_sign_in` runs `proposed()` with `assert_properties`: both `always` properties hold, and every row that `on` keeps for the fix is reached.
  - `the_fix_keeps_the_finding_s_sign_in` replays the finding's schedule under the fix: B's `forget` leaves A's SignedIn.
  - `the_fix_rereads_after_the_resume_branch` replays the resume branch's schedule under the fix: B's `request_code` finds A's SignedIn where it expected Pending(c0), throws its code away, and `start` reads the file again, refreshes the SignedIn and returns it.
  - `the_fix_requests_after_forgetting_its_own_pending` replays a resume branch whose code the browser denied: B's `forget` removes its own Pending, so its `request_code` expects no file and saves Pending(c1) with no re-read.
  - `the_fix_forgets_only_the_polled_pending` checks the predicate on each edge state: no file, an unreadable file, another code's Pending, and a SignedIn. No step leaves the file unreadable once a process saved, so for the unreadable file it also steps one `forget` from a state built for it, under the fix and as the code is.
  - `the_fix_still_reports_expired` shows the fix's limit: the finding's loser keeps the SignedIn but still fails Expired.
- **The fix's parts.** `the_fix_needs_the_comparison`, `the_fix_needs_the_forget_lock`, `the_fix_compares_at_the_save` and `the_fix_needs_the_request_guard` each drop one `Fix` field through `proposed_without(..)` (The fix).

## The fix

The fix is a design for a later PR. No product code has it yet.

```text
forget(polled)              under a lock: remove cloud.json only while it holds
                            Pending(polled); otherwise leave it
request_code(expected)      POST /api/auth/device/code without the lock; then, under
                            the lock, save the new Pending only while cloud.json still
                            holds `expected`; otherwise throw the new code away and
                            start reads cloud.json again
```

`expected` is the file as the process last knew it: what `start` read, or no file after the resume branch's `forget` removed its own Pending (`after_forget`).

The POST runs without the lock because holding it across a network call would block every other `ployz` process's locked writes for the POST's length. A mismatch costs one code no process knows, which Cloud keeps as a pending row until it expires 30 minutes later (`better-auth@1.7.16/dist/plugins/device-authorization/index.mjs:20`). The POST changes only that new row, which no other process reads, so the model takes the POST, the compare and the save as one step, and leaves a thrown-away code unminted. The compare must sit at the save, after the POST: one made before it and released for the POST leaves the slow code request's window open, which `compares_before_post` shows.

| Part | What it keeps | `Fix` field | Test, and the `always` property that breaks without it |
|---|---|---|---|
| The device-code comparison in `forget` | A waiter, a resume or a Command whose code another poll spent leaves the SignedIn that poll saved | `forgets_any_file` | `the_fix_needs_the_comparison`, `APPROVED_SIGN_IN_KEPT` |
| The lock around `forget`'s compare and its removal | A save that lands between them. Without it, a `forget` reads its own Pending, a `finish` save lands, and `remove_file` removes the SignedIn | `forget_unlocked` | `the_fix_needs_the_forget_lock`, `APPROVED_SIGN_IN_KEPT` |
| The guard on `request_code`'s save | A `start` that read the file before a login saved its SignedIn. That covers the slow code request and the resume branch: the resume branch's `forget` leaves A's SignedIn, and its `request_code` would replace it | `request_overwrites` | `the_fix_needs_the_request_guard`, `APPROVED_SIGN_IN_KEPT`, by the slow request and by a replay of the resume branch |
| That guard's compare at the save, under the lock, after the POST | A save that lands while the POST runs. Without it, the compare finds the file `start` read, A's `finish` saves during the POST, and the Pending is written over the SignedIn | `compares_before_post` | `the_fix_compares_at_the_save`, `APPROVED_SIGN_IN_KEPT` |

The resume branch needs no guard of its own: the request guard covers it, as `the_fix_rereads_after_the_resume_branch` shows.

The lock must also cover `finish`'s and `start`'s saves for the compare to mean anything, since those are the saves the compare races. In the model every write under the fix is one atomic step. Which lock the later PR takes, and where its file lives, is that PR's choice.

What the fix keeps, and what the later PR must decide:
- **The loser still fails Expired.** B's poll still gets `invalid_grant`, which `poll` reads as Expired (`:679`). With the fix, B's terminal still prints "the sign-in code expired before it was approved" while the file holds A's SignedIn (`the_fix_still_reports_expired`). The fix PR may want `forget` to report the SignedIn it left, or `wait` to read the file again on `invalid_grant`.
- **A refresh can save a token a logout ended.** `start` reads a SignedIn, get-session honours it, a logout signs it out and clears the file, and the refresh saves it back (`:477-486`). The row "start's refresh saves a SignedIn whose session a logout ended meanwhile" reaches it on both models. The next `start` finds the session ended and requests a code (`:478`, `:718-719`), and a Command returns the token without asking Cloud (`:442`).
- **A waiter can sign in after a logout cleared its Pending.** The row "a waiter signs in after a logout read its Pending and cleared cloud.json" reaches it on both models. The logout printed "Signed out of <cloud>." and the file then holds a SignedIn.
- **A stale refresh can overwrite a newer live sign-in.** With three logins, on both models: A signs in with c0; B's `start` reads SignedIn(c0) and get-session honours it (`:470`, `:478`); a logout signs c0 out at Cloud (`:548`, `:559-565`); C's `start` finds c0 ended and requests c1 (`:478`, `:718-719`, `:503`), and C signs in with c1 (`:693-702`); then B's refresh saves SignedIn(c0) over SignedIn(c1) (`:484`). Cloud still honours c1 and no file holds its token, the finding's orphan. `APPROVED_SIGN_IN_KEPT` holds, because the file holds a SignedIn, though one whose session ended (`approved_kept`). A 13-action replay with `follow` on `SignInStore { logins: 3, ..proposed() }` reaches it: `Step(0)`, `Step(0)`, `Approve(c0)`, `Step(0)`, `Step(0)`, `Step(1)`, `Step(4)`, `Step(2)`, `Step(2)`, `Approve(c1)`, `Step(2)`, `Step(2)`, `Step(1)`; on `as_is()` it ends the same. The fix leaves `start`'s refresh save unguarded. The later PR must decide whether to guard it as `request_code`'s save is, saving only while the file still holds the SignedIn `start` read.
- **A logout can clear a sign-in saved after its read.** Logout reads Pending(c0), which it does not send to Cloud (`:553-558`). A's `finish` saves SignedIn(c0), and logout's `clear` removes it (`:595`). A printed "Signed in to …" and the logout "Signed out of <cloud>.", and Cloud keeps a session no file holds, the same orphan as the finding. The row "a logout's clear removes a SignedIn saved after its read" reaches it on both models. `APPROVED_SIGN_IN_KEPT` does not catch it, since a logout step resets `kept`. The later PR could make logout's `clear` compare, under the same lock, against what logout read.

## Read a counterexample

A failure prints the test name, the property, the model's flags, and a numbered story cut at the first state in BFS order that breaks the property, so the last row is the broken state. A replayed schedule (`follow`) prints "a schedule" in place of the property. For a `sometimes`, the story is cut at the first state that reaches it. `breaks` keeps that first path with a single-thread visitor and stops at the first discovery. `breaks_where` keeps the first path that also passes a filter on the path, and explores the whole model. One thread keeps the path the same from run to run.

These are the last two rows of `current_code_lets_a_losing_waiter_forget_an_approved_sign_in`'s first story, the `follow` replay of the finding:

```
 8. Login B: wait: after its sleep, poll: Cloud answers invalid_grant, because c0 is spent, and poll reads it as Expired (`ployz_client::cloud::login::poll`); forget is next (`ployz_client::cloud::login::wait`)
    cloud.json: SignedIn(c0) | Cloud: c0 Spent { ended: false } | Login A: Done(SignedIn) | Login B: Forgetting { code: c0, answer: Spent, then: Return } | Command: Idle | Logout: Idle
 9. Login B: forget: clear removes cloud.json, which held SignedIn(c0) (`ployz_client::cloud::login::forget`, `ployz_client::cloud::login::CredentialStore::clear`); ployz login fails, "the sign-in code expired before it was approved", next: ployz login (`ployz_client::cloud::login::forget`, `ployz::handlers::login::login`, `ployz_client::failure::Failure::from`)
    cloud.json: none | Cloud: c0 Spent { ended: false } | Login A: Done(SignedIn) | Login B: Done(Expired) | Command: Idle | Logout: Idle
```

The same test then prints a second story, rows 0 to 8, the start and eight steps: the checker's own first path to that end state, in which B requests c0 and A resumes it.

Each row is one step, named for who takes it: Login A, Login B, Login C (with three logins), Command, Logout, Browser or Clock. A row names the functions it copies by path. The line under it is the state after the step:
- `cloud.json` is what the file holds: none, unreadable, `Pending(cN)` or `SignedIn(cN)`. A SignedIn's code names the token it was exchanged for.
- `Cloud` lists each minted code and its `Grant`.
- Each process's `Pc` is its next step. `Requesting { expect }` is the file the fix's save must still find, and `None` on the code as it is.

A row that skips a guard says "(under Broken)" when a flag is set. A story that starts mid-path, as `a_late_resume_..`'s second print does, starts with "from the state above".

A test that fails inside `assert_properties` (`the_fix_keeps_an_approved_sign_in`) reports only the first property it finds broken, and prints the raw actions instead of the rows. In those actions, `Step(0)` is Login A, `Step(1)` Login B, `Step(2)` Login C, `Step(3)` the Command and `Step(4)` the logout (`MAX_LOGINS`, `COMMAND` and `LOGOUT`); `Approve(cN)`, `Deny(cN)` and `Lapse(cN)` are the browser's and the clock's. To see the rows, call `breaks` with that model and property in a scratch test.

## Real bug or model error

A counterexample is a **lead**, not a verdict. Before calling it a bug, confirm each step of the story against the line it cites. Each `Pc`, `Branch` and `Answer` variant's doc comment names its lines, and `reads_as` prints the statement each step copies.

- If a step does something the code cannot, fix the model and say so. The usual suspects:
  - `actions` and `offers`, which decide what is offered in each state;
  - `SignInStore::step`, for each process's steps;
  - `request`, `forget`, `after_forget` and `polls`, for the branches;
  - `poll`, for Cloud's answers.
- If every step matches the code, it is a finding. Keep the property and the model as they are, since weakening either to go green hides the bug.

## Breaking a guard yourself

Set its `Broken` flag through `as_is_without`, or its `Fix` field through `proposed_without`. That changes one model, so only the tests that set the flag see it. Add `--no-fail-fast` to the nextest command, so every red test is listed.

Which kind of property each flag breaks, from a scratch run that checked each flagged model in full and listed the rows its unflagged model reaches but it does not:

| Flag | `always` properties that break | `sometimes` rows left unreached |
|---|---|---|
| `save_tears`, on the code as it is | `NO_TORN_READ`, beside the finding's `APPROVED_SIGN_IN_KEPT` | the six rows that read the file a save wrote at the save's own step, which now holds unreadable: "request_code saves a new Pending", both refresh rows, "a waiter signs in", "signed_in's poll_once gets the token and finish saves SignedIn" and "a waiter signs in after a logout read its Pending and cleared cloud.json" |
| `forgets_any_file` | `APPROVED_SIGN_IN_KEPT` | the five fix rows where a `forget` leaves the file: "the fix's forget leaves a SignedIn", "… leaves another code's Pending", "… finds no cloud.json", "signed_in's forget leaves a SignedIn under the fix" and "under the fix, a waiter whose poll got invalid_grant still fails Expired beside the SignedIn" |
| `forget_unlocked` | `APPROVED_SIGN_IN_KEPT` | none |
| `compares_before_post` | `APPROVED_SIGN_IN_KEPT` | none |
| `request_overwrites` | `APPROVED_SIGN_IN_KEPT` | "the fix's request_code finds cloud.json changed and start reads it again" |

The scratch test that printed it follows. Put it at the end of `mod tests`, before its closing brace (`mod tests` is the file's last item), and run it like the lift snippet below, with `-E 'test(=sign_in_store::tests::scratch_flag_kinds)'` and without `--release`; it takes about 2 s of nextest time.

```rust
    #[test]
    fn scratch_flag_kinds() {
        let runs = [
            ("save_tears on as_is", as_is(), as_is_without(Broken { save_tears: true })),
            ("forgets_any_file on proposed", proposed(), proposed_without(Fix { forgets_any_file: true, ..Fix::default() })),
            ("forget_unlocked on proposed", proposed(), proposed_without(Fix { forget_unlocked: true, ..Fix::default() })),
            ("compares_before_post on proposed", proposed(), proposed_without(Fix { compares_before_post: true, ..Fix::default() })),
            ("request_overwrites on proposed", proposed(), proposed_without(Fix { request_overwrites: true, ..Fix::default() })),
        ];
        for (name, base, model) in runs {
            let baseline = check(base);
            let checker = check(model);
            println!("{name}: {} states", checker.unique_state_count());
            for property in model.properties() {
                let found = checker.discovery(property.name).is_some();
                match property.expectation {
                    Expectation::Always if found => println!("  always breaks: {}", property.name),
                    Expectation::Sometimes if !found && baseline.discovery(property.name).is_some() => {
                        println!("  sometimes unreached: {}", property.name)
                    }
                    _ => {}
                }
            }
        }
    }
```

An edit to the model's code changes every model at once. For this PR, each edit below was switched on alone in a scratch copy of `core/crates/ployz-verify/src/sign_in_store.rs`, run with `--no-fail-fast`, and reverted. "Login" means a `who` that is not `COMMAND`.

| Edit, by function | Tests that went red |
|---|---|
| B1. `compares`: `self.fix.is_proposed() && ..` read as `(self.fix.is_proposed() \|\| true) && ..`, so the code's `forget` compares too | 8: `current_code_lets_..`, `a_cloud_command_..`, `a_waiter_forgets_..`, `a_late_resume_..`, `a_stale_refresh_..`, `current_code_breaks_only_the_finding`, `forget_reads_nothing`, `the_fix_forgets_only_the_polled_pending` (its as-is step) |
| B2. `expect`: `(self.fix.is_proposed() && ..).then_some(read)` read with `self.fix.is_proposed()` true, so the code's `request_code` guards its save too | `a_slow_code_request_..` |
| B3. `save`: `if self.broken.save_tears` read as `if false` | `save_writes_a_temp_file_and_renames_it`, `forget_reads_nothing` (its replay needs the torn step) |
| B4. `save`: `if self.broken.save_tears` read as `if true` | 13: `current_code_breaks_only_the_finding` (`NO_TORN_READ`), `current_code_lets_..`, `a_slow_code_request_..`, `a_late_resume_..`, `a_waiter_forgets_..`, `a_stale_refresh_..`, `the_fix_keeps_an_approved_sign_in`, `the_fix_keeps_the_finding_s_sign_in`, `the_fix_needs_the_comparison`, `the_fix_needs_the_request_guard`, `the_fix_compares_at_the_save`, `the_fix_rereads_after_the_resume_branch`, `the_fix_requests_after_forgetting_its_own_pending` |
| B5. `compares`: its body `self.fix.is_proposed() && !self.proposal().forgets_any_file` replaced by `false`, so the fix's `forget` removes whatever the file holds | 7: `the_fix_keeps_an_approved_sign_in`, `the_fix_keeps_the_finding_s_sign_in`, `the_fix_forgets_only_the_polled_pending`, `the_fix_needs_the_forget_lock`, `the_fix_needs_the_request_guard`, `the_fix_rereads_after_the_resume_branch`, `the_fix_still_reports_expired` |
| B6. `compares`: `!self.proposal().forgets_any_file` read as `true` | `the_fix_needs_the_comparison` |
| B7. `forget`: `self.proposal().forget_unlocked` in `SignInStore::forget` read as `false` | `the_fix_needs_the_forget_lock` |
| B8. `expect`: `!self.proposal().request_overwrites` read as `true` | `the_fix_needs_the_request_guard` |
| B9. `expect`: its body `(self.fix.is_proposed() && !self.proposal().request_overwrites).then_some(read)` replaced by `None`, dropping the fix's request guard | `the_fix_keeps_an_approved_sign_in`, `the_fix_needs_the_comparison`, `the_fix_compares_at_the_save`, `the_fix_rereads_after_the_resume_branch` |
| B10. `forgets`: `file == File::Pending(polled)` read as `matches!(file, File::Pending(_))` | `the_fix_forgets_only_the_polled_pending`, `the_fix_keeps_an_approved_sign_in` |
| B11. `forget`, right after `let removes = ..;`: `if self.fix.is_proposed() && who != COMMAND && then == Then::Return && !removes && matches!(state.file, File::SignedIn(_)) { return Pc::Done(Outcome::SignedIn); }`. `then == Then::Return` picks the wait loop's `forget`, since the resume branch's has `Then::Request`; it records no branch and sets no `kept` | `the_fix_still_reports_expired`, `the_fix_keeps_an_approved_sign_in`, `the_fix_keeps_the_finding_s_sign_in` |
| B12. `request`: `self.proposal().compares_before_post` in `SignInStore::request` read as `false` | `the_fix_compares_at_the_save` |
| B13. `saved`: `state.kept = [false; MAX_CODES];` before the SignedIn's bit is set, so the property watches only the last returned token | `a_stale_refresh_does_not_hide_a_live_sign_in` |
| B14. `forget`, right after `let removes = ..;`: `let removes = removes && !(!self.compares() && who != COMMAND && matches!(state.file, File::SignedIn(_)));`, so on the code as it is a Login's `forget` leaves a SignedIn | `current_code_lets_..`, `a_late_resume_..`, `a_waiter_forgets_..` |
| B15. `after_forget`: `if removed` read as `if false`, so a resume branch that removed its own Pending still expects it | `the_fix_requests_after_forgetting_its_own_pending` |
| B16. `forget`: `if self.compares()` read as `if true`, so the code's `forget` reads the file before its `clear` | `forget_reads_nothing` |

A side-effect failure is a test whose pinned path or expected rows your edit already moved. A guard that no longer earns its keep fails with its flag alone, on a model with no other edit.

Each of the 36 `COVERAGE` rows was then made unreachable alone, with its predicate replaced by one that never holds. Every row turned the test that expects it red: `current_code_breaks_only_the_finding` for a `Both` or `AsIs` row, `the_fix_keeps_an_approved_sign_in` for a `Both` or `Fix` row, and only those.

A scratch test inside `sign_in_store::tests` can call the module's private helpers. Put it at the end of `mod tests`, before the file's last closing brace, run it alone with a nextest filter that matches only its name, and delete it before you commit. The snippet below lifts the login bound to three:

```
cd core && cargo nextest run -p ployz-verify -E 'test(=sign_in_store::tests::scratch)' --no-capture --release
```

```rust
    #[test]
    fn scratch() {
        let fixed3 = SignInStore { logins: 3, ..proposed() };
        let checker = check(fixed3);
        println!("fixed, 3 logins: {} states", checker.unique_state_count());
        checker.assert_properties();
        let as_is3 = SignInStore { logins: 3, ..as_is() };
        let checker = check(as_is3);
        println!("as is, 3 logins: {} states", checker.unique_state_count());
        assert!(checker.discovery(APPROVED_SIGN_IN_KEPT).is_some());
        assert!(checker.discovery(NO_TORN_READ).is_none());
        harness::assert_reached(COVERAGE, &as_is3, &checker);
    }
```

Expected: it passes and prints `fixed, 3 logins: 8114298 states`, then `as is, 3 logins: 12083579 states`. To run it and the flag-kinds snippet in one build, put both in and use `-E 'test(=sign_in_store::tests::scratch) | test(=sign_in_store::tests::scratch_flag_kinds)' --no-capture --release`. The test takes about 45 s of nextest time; a cold release build of the crate's dependencies adds about a minute before it.

## Bounds and blind spots

The bounds, and why each leaves out no new state:
- **Two logins by default.** `MAX_LOGINS` is 3, so a scratch model can run three (the snippet above). With three, the fix still holds both `always` properties and reaches every row, though `APPROVED_SIGN_IN_KEPT` accepts any SignedIn and so misses the stale refresh under What the fix keeps, and the code as it is still breaks only `APPROVED_SIGN_IN_KEPT` and reaches every row whose `on` is `everywhere` or `model.fix.is_shipped()`.
- **One Command and one logout, each once.** A Command's steps are a subset of a resume: it reads the file, polls once, and finishes, forgets or returns (`:439-450`, `:639-650`). It never requests a code. A second Command would add a second one-shot poller, and the three-login lift already adds a second resume poller beside the first. A second logout reads and clears as the first does, and the property already resets at the first. Neither bound was lifted.
- **At most one minted code per login.** Only `post_and_save` mints, and it saves the code at once; a login that saved its Pending waits and never starts again. Under the fix a login can reach `request_code` more than once: its resume branch's `forget` leads to it, and a re-read leads back to `start`, which can reach it again. A re-read throws its code away before `mint`, so the model never mints it (`the_fix_rereads_after_the_resume_branch` ends with only c0 minted). `MAX_CODES` is `MAX_LOGINS`.
- **The model has no clock.** The wait loop polls only once Cloud would answer otherwise: an `authorization_pending` poll changes nothing (`:519`), so `offers` holds a waiter back while its code waits, and the model has no step for `slow_down`. That leaves out timing, not orders: every order of polls is explored. On the real CLI, `slow_down` decides which order happens (The timing condition).

The other processes can step between any two of a process's file operations. Each read and write in the model, and why its steps are the code's:
- **`start`'s read and get-session** (`:470`, `:478`) are one step. A logout can end the session between them. In the model the logout's step comes first: it ends the session and leaves the file for its own clear, so `start` reads the SignedIn and finds it ended, as it would.
- **`start`'s refresh save** (`:484`) is its own step, `Pc::Refreshing`. A logout can sign out and clear between the read and it, which the refresh row above reaches.
- **`start`'s read and `request_code`** (`:470`, `:503`) are separate steps, `Pc::Requesting`, so any process can write between them. That is the slow code request's window.
- **`request_code`'s POST and save** (`:612-631`) are one step. The POST changes only Cloud's new row, which no other process knows until the save names it, so nothing another process does between them depends on it. Under the fix the compare joins them at the save; under `compares_before_post` the compare is its own step, and the POST and save are another (`Pc::Posting`).
- **`poll_once`'s poll** (`:489`, `:445`) and the **wait loop's sleep and poll** (`:515-516`) are one step each. A sleep touches nothing.
- **`finish`'s get-session and save** (`:693-702`) are one step, after the poll's step. Only the process that polled holds the token, and the file holds a Pending until this save, so no logout can sign the session out before it (`:553-558`).
- **`forget`'s `clear`** (`:736-737`) is one step and reads nothing. Under the fix, its compare and removal are one step under the lock, or two under `forget_unlocked` (`Pc::Removing`).
- **`signed_in`'s `load`** (`:440`) is its own step.
- **`logout`'s read and its POST to `/api/cli/logout`** (`:548`, `:560-565`) are one step, and its `clear` (`:595`) is another. The POST ends only the session of the token logout read, and every other process reads that session only through a get-session; a read between the two orders the same way before the logout's step.

Left out:
- **`set_organization`** (`:402-413`) saves the SignedIn its caller got from `signed_in` moments before, with a new Organization (`:411`), for `ployz org use` and `ployz org new` (`use_organization` and `new_organization` in `core/crates/ployz-client/src/cloud/account/org.rs`). It always leaves a SignedIn, so it cannot remove one. But it is a stale write: it can put an older SignedIn over a newer one, or over a Pending a login just saved, which the model does not explore.
- `OtherCloud` (`:471-476`), and a Pending of another Cloud, which `start` treats as no file (`:501`). The model has one Cloud.
- A pasted token, with which `credential` never reads the file (`credential` in `core/crates/ployz-client/src/cloud/account/credential.rs`).
- `ployz login --json` without `--wait`, which returns after `start` (`core/crates/ployz/src/handlers/login.rs:93-104`). It is a login that never takes its wait step, which the model reaches.
- `logout`'s unreachable, 401 and 403 replies (`:566-581`). Each still clears the file (`:595`); the model's logout always ends a SignedIn's session.
- Errors: `finish`'s get-session failing, or answering 401, which `finish` returns as Ended (`:693-695`, `:718-719`), Io from `save` or `clear`, and a reply `poll` cannot read (`:680-682`).
- How long any step takes, and `slow_down`.

A green model says nothing about them. Cover the code ones with:

```
cd core && cargo nextest run -p ployz cloud::login
```

Expected: `11 tests run: 11 passed`.

## Keep the model in step

When a change alters how a process reads or writes `cloud.json`, or how Cloud answers the token poll, change the model in the same PR. Examples: a lock, a compare before a write, a new writer, a new caller of `signed_in`, a retry on `invalid_grant`.

1. Update the function that copies the product function you changed, and the `reads_as` arm that prints it:
   - `start`: the `Pc::Idle` arm of `step` for a login, `Pc::Refreshing` and `Pc::Resuming`.
   - `request_code`: `request`, `post_and_save` and `Pc::Posting`.
   - `wait`, `poll_once` and `poll`: `polls`, `poll` and `offers`.
   - `finish`: `Pc::Finishing` and `saved`.
   - `forget` and `clear`: `forget`, `forgets`, `after_forget` and `Pc::Removing`.
   - `save`: `save` and `Pc::Torn`.
   - `signed_in`: the `COMMAND` arm of `step`.
   - `logout`: the `LOGOUT` arm of `step` and `Pc::Clearing`.
2. If the change adds a guard, add a `Broken` flag that removes it, and a test naming the property it keeps.
3. If the change ships the fix, model it as the code writes it and make it the default. Then turn the finding tests into a `Broken` flag that restores the old `forget` and save, and keep the tests, since their printed paths are the record of what the fix keeps out.
4. If the change adds a branch, add a `COVERAGE` row whose predicate requires the branch it names (`took`).
5. Every `State` field is read: `file`, `grants`, `pcs`, `kept` (by `approved_kept`), `torn_read` (by `NO_TORN_READ`) and `took` (by the rows). A field that is only written still splits states, so remove one that nothing reads.
6. Move the header's `sync:` forward only after you confirmed each covered function still reads as the model says.

## Coverage

Each model step is a copy of code at the sync commit. Reread these when a diff touches them:

- `core/crates/ployz-client/src/cloud/login.rs`: `CredentialStore`'s `load`, `stored_sign_in`, `replaceable`, `save`, `clear` and `set_organization`; `signed_in`, `start`, `wait`, `logout`, `request_code`, `poll_once`, `poll`, `finish`, `session` and `forget`; and `LoginError`'s messages.
- `core/crates/ployz/src/handlers/login.rs`: `login`, `announce` and `logout`. After it prints the sign-in, `login` runs `trust_this_device` (`core/crates/ployz/src/handlers/key/login.rs`), which acts with the SignedIn it was handed and writes no `cloud.json`.
- `core/crates/ployz-client/src/cloud/account/credential.rs`: `credential`; and `core/crates/ployz-client/src/cloud/account/org.rs`: the `set_organization` callers, `use_organization` and `new_organization`.
- `core/crates/ployz/src/handlers/login/agent.rs`: `login` and `logout`; and `core/crates/ployz/src/handlers/key.rs`: `person`. Each calls `signed_in`.
- `core/crates/ployz-client/src/atomic_file.rs`: `replace`, which `save` writes through.
- `core/crates/ployz-client/src/failure.rs`: `impl From<LoginError> for Failure`, which sets the `next` for `SignedOut`, `Expired`, `Denied` and `Ended`.
- `core/crates/ployz-client/src/cloud/login/wire.rs`: `DeviceTokenError::from_wire`, which names the token poll's answers.
- `dashboard/src/modules/identity/auth.server.ts`: `cliSignInPlugins`, its `deviceAuthorization` options and `deviceGrantSigned`, and the `session` options.
- `dashboard/pnpm-lock.yaml`: the `better-auth` version, and with it `redeemDeviceCode`'s answers and the session expiry.

The header's `sync:` commit is the `main` this model was checked against, and every line cited above is at it. Code in the list above that changed after it has not been rechecked.
