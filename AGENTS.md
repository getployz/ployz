# Workspace

- `core/` is the engine, CLI and daemon (Cargo). `dashboard/` is Ployz Cloud (pnpm). `minter/` holds the GitHub App key, sits outside Cloud's trust domain and never imports Cloud code.
- `docs/user/` describes shipped behavior. Check it before deciding how something works today, and update it in the same change when user-visible behavior changes.

# Change workflow

- CI is the PR gate. Locally run only focused checks for what you changed (typecheck, lint, fmt, the changed tests); run a full suite only to reproduce a CI failure.
- Before retrying a failure as a flake, run the test with its siblings on main. If main fails too, fix main.
- A bug outside your task: score how often users hit it (F) and how bad it is (S), 1 to 10. S is 10 for data loss, an exposed secret or a security hole, 9 for an outage that doesn't heal, 5 for a broken flow with a workaround, 2 for cosmetic. Fix it only when F×S ≥ 15 or S ≥ 9; otherwise file an issue with both scores.
- Write a test only when it goes red on a bug a user would hit and stays green through a refactor. Tests that mirror source text, copy, constants or call counts are tautological.

# Cloud security bar

- A breach of Ployz Cloud must not let the attacker mass-leak customer secrets or volume and database data, or add a Server or Device. Secrets and volume data reach only containers whose spec a user signed: with a passkey, the full-access CLI, or a verified branch build.
- Accepted residuals: a compromised Cloud that swaps or reorders what runs without getting data, a tampered approval page shown during the breach, and Sealed values that log masking misses (encoded copies, values under 6 bytes, values cut by Docker's 16 KiB line split). Name these once in the PR body; they need no fix.
- Judge security findings by this bar: a hole is a way to get secrets or volume data out, or add a Server or Device, from Cloud alone.
