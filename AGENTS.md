# Workspace

- `core/` owns the engine, CLI, daemon, SDK, native helpers, and releases. Run Cargo there and follow `core/CODING_STANDARDS.md`.
- `dashboard/` owns Ployz Cloud: web, worker, durable workflows, and self-host packaging. Run pnpm there.
- `minter/` holds hosted Cloud's GitHub App key, gives Cloud only read tokens and narrow build operations, and never imports Cloud code. Run pnpm there.
- Before designing Engine behavior or Cloud code that drives it, read `core/DESIGN.md`. Dashboard UI follows `dashboard/DESIGN.md`.
- `docs/user/` is what users see, one job per page (budgets in STYLE.md). Rewrite the owning paragraph, don't add a qualifier or section, and cut what's untrue.

# Replies

The reader owns the product and may have been away for days. They know servers, volumes and passkeys. Explain any other name in a few words.

- Say what changed for people using Ployz, or what you need. Leave out internals, step names, PR nicknames and passing checks.
- Stay under 150 words, even on big topics, and offer the rest. Routine news is one or two sentences.
- For each decision: what users see under each choice, your pick, and why. "Yes" must be a full answer.
- "I don't get it" means you said too much. Give one everyday reason, under 100 words, no new detail.
- Asked how to build something, propose one small change: one control where people already look, no new roles, commands or schedules, no file names.
- End with one line on any bug you saw and left alone, however small.

# Change workflow

- GitHub CI is the PR gate. Locally, run only typecheck, lint, rustfmt, the real-wait lint, the dashboard's static-analysis tests, and tests for the code you changed. Run a full suite (`pnpm pr:check`, `pnpm test`, `cargo nextest run`, workspace clippy) only to reproduce a CI failure.
- Watch every PR you open or queue until it merges.
- Before calling a failure a flake, run the test with its siblings on main. If main fails too, fix main.
- A bug outside your task: score how often users hit it (F) and how bad it is (S), 1 to 10. S: 10 data loss, exposed secret or security hole, 9 an outage that doesn't heal, 5 a broken flow with a workaround, 2 cosmetic. Fix it only when F×S is 15 or more, or S is 9 or more. Otherwise leave it alone. Never file a GitHub issue.
- The model sheet, `~/.config/t3-pstack/models.md`, changes mid-thread. Reread it before every round of subagents.

# Proof

- Prove a change by using it: dashboard UI with the `verify-dashboard` skill (`SERVERS=1` for runtime UI), real Machines (daemon, Docker, WireGuard, ZFS, moves) with `verify-server` before cloud VMs, ordering and concurrency with the Stateright models in `core/crates/ployz-verify`.
- Write a test only when it goes red on a bug a user would hit and stays green through a refactor. Delete tests that mirror source text, copy, constants or call counts, labels that restate a title, and pass-through components.
- Worth a test: refusals, destructive ops, retry and run-twice idempotency, secrets and keys, parsing another program's output, and bytes another release reads (wire text, on-disk names, label keys).
- Extend the case covering that branch before adding one, at the lowest layer that goes red. A bug fix lands with a test that goes red without it.
- A change to a pinned image's source publishes the image from its branch, pins that digest, and is proven on that image.

# Cloud security bar

- Must hold: someone who takes over Ployz Cloud must not be able, from Cloud alone and at any moment, to get Sealed values or volume and database data out, or to add a Server, a Device or a key your Servers accept signatures from. "From Cloud alone" means without waiting for a person to approve, sign or run anything. Waiting for a routine or automatic operation (a git push deploy under a rule, a CI key rollout, an auto-deploy) counts as no wait. Any way to do this blocks landing. The dashboard holds no signing key: a Server takes each change only on the person's passkey signature for that change. Cloud widening what a signature covers is a hole. Secrets and volume data reach only containers whose spec a user signed (with a passkey, the full-access CLI, or a verified branch build) or whose image a user-signed registry rule admits.
- Lower bar: an attack that must wait for a person to do something rare and deliberate during the breach, such as a dashboard action, a Volume restore or a Server removal, then tampers with or repurposes it. Fix it if small, else name it once as a residual in the PR body, with no block or extra reviews.
- Accepted: a compromised Cloud that swaps or reorders what runs without getting data, a tampered approval page during the breach, and Sealed values that log masking misses on the way to Cloud: encoded copies, values under 6 bytes, and values cut by Docker's 16 KiB line split. Name these once as residuals.
- Point reviewers at this bar.

Draw a diagram where it saves words. Show UI with screenshots or prototypes, never ASCII.
