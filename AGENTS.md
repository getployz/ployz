# Workspace

- `core/` is the engine, CLI and daemon (Cargo). `dashboard/` is Ployz Cloud (pnpm). `minter/` holds the GitHub App key, sits outside Cloud's trust domain and never imports Cloud code.
- `docs/user/` describes shipped behavior. Check it before deciding how something works today, and update it in the same change when user-visible behavior changes.

# Change workflow

- CI is the PR gate. Locally run only focused checks for what you changed (typecheck, lint, fmt, the changed tests); run a full suite only to reproduce a CI failure.
- Before retrying a failure as a flake, run the test with its siblings on main. If main fails too, fix main.
- A bug outside your task: score how often users hit it (F) and how bad it is (S), 1 to 10. S is 10 for data loss, an exposed secret or a security hole, 9 for an outage that doesn't heal, 5 for a broken flow with a workaround, 2 for cosmetic. Fix it only when F×S ≥ 15 or S ≥ 9; otherwise file an issue with both scores.
- Write a test only when it goes red on a bug a user would hit and stays green through a refactor. Tests that mirror source text, copy, constants or call counts are tautological.

# Cloud security bar

- Must hold: someone who takes over Ployz Cloud must not be able, from Cloud alone and at any moment, to get customer secrets (Sealed values) or volume and database data out, or to add a Server, a Device or a key your Servers accept signatures from. "From Cloud alone" means without waiting for a person to approve, sign or run anything. Waiting for a routine or automatic operation, such as a git push deploy under a rule, a CI key rollout or an auto-deploy, counts as no wait. A way to do this is a security hole and blocks landing. Secrets and volume data reach only containers whose spec a user signed: with a passkey, the full-access CLI, or a verified branch build.
- Lower bar: an attack that only works if the attacker waits for a person to deliberately do something rare during the breach, such as a dashboard action, a Volume restore or a Server removal, then tampers with or repurposes it. Fix it when the fix is small. Otherwise name it once as a residual in the PR body. It doesn't block landing and gets no extra review rounds.
- Accepted: a compromised Cloud that swaps or reorders what runs without getting data, a tampered approval page shown to people approving during the breach, and Sealed values that log masking misses on their way to Cloud's log history: encoded copies, values under 6 bytes, and values cut by Docker's 16 KiB line split. Name these once as residuals and move on.
- Point reviewers and swarm testers at this bar, and judge their findings by it.
