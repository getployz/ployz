# Release

Two human steps. Everything else is automation.

```text
1. git tag && git push     → CI creates a GitHub draft
2. Edit Notes, click Publish
     stable  → ployz.sh/stable, /v<major>/stable, both betas
     beta    → ployz.sh/beta, /v<major>/beta
```

No `next` branch. Features and fixes both land on `main`. Beta is a tag.

## Cut a release

1. From `core/`, set `[workspace.package] version` in `Cargo.toml` to the version you will tag (`0.2.0` or `0.3.0-beta.1`). `check-release-tag.sh` rejects a tag if the Cargo version is missing or differs.
2. Merge that commit to `main`.
3. Tag and push:

```sh
git tag v0.2.0
git push origin v0.2.0
```

Beta: `v0.3.0-beta.1` with Cargo version `0.3.0-beta.1`. `-rc` and every other suffix are rejected.

4. Wait for the Release workflow. The tag run validates the tag and commit, builds the six CLI and daemon archives using the shared kache/R2 cache, builds and pushes `ghcr.io/getployz/ployz-cloud:<tag>`, and opens a **draft** GitHub release (`--prerelease` on beta tags) with `ployz-cloud-compose.yml` (pinned to the tag) and `ployz-cloud.env.example` attached for self-hosting ([operator guide](../../dashboard/self-host/README.md)).
5. Fill `## Notes` as [Release notes](#release-notes) describes. Nick approves the notes before Publish. Click **Publish**. That click is the review gate. Drafts are not public downloads.

The `ghcr.io/getployz/ployz-cloud:<tag>` image is pushed during the draft run and is pullable by exact tag before Publish; only Publish announces it and moves the channel pointers.

Automatic releases run the workflow version stored in the tagged commit. For recovery using the current workflow, dispatch `release.yml` from `main` with `tag` and its expected commit `sha`.

`main` pushes populate the shared R2 compiler cache through the checks selected for that change. Release archive checks run when packaging inputs, Cargo manifests, `Cargo.lock`, or `core/.cargo` change. Cloud reuses a native SDK and config WASM artifact only when their source-input hash matches exactly, and builds from source on a miss. These checks do not publish releases. Only `main` pushes receive R2 write credentials, and a `main` push without them fails rather than silently skipping cache writes. PR, tag, release, scheduled, and manual runs use separate R2 read-only credentials. GitHub Actions variables `KACHE_S3_BUCKET`, `KACHE_S3_ENDPOINT`, and `KACHE_S3_REGION` select the bucket; secrets `KACHE_S3_ACCESS_KEY_ID` and `KACHE_S3_SECRET_ACCESS_KEY` provide write access. Create a separate R2 token with **Object Read only** permission scoped to the cache bucket, and store its credentials as `KACHE_S3_READ_ACCESS_KEY_ID` and `KACHE_S3_READ_SECRET_ACCESS_KEY`. Same-repository PRs reuse the shared cache with these read-only keys. Both credential pairs must be configured. GitHub does not expose these secrets to fork PRs.

## Confidence before Publish

`ci.yml` selects checks for PR and `main` changes and reports one `CI ready` result. Require that check in branch protection after the workflow lands. Rust lint and tests run independently; Cloud static checks, SDK preparation, frontend builds, and tests have separate results. No workflow runs the ignored cluster suite. Run it by hand with `core/scripts/run-layer3-tests.sh`, which builds a testkit image of the checkout and writes per-suite logs, with five-minute suite limits and no whole-batch retries. It is informing: a red run does not block a tag or Publish.

The live agent eval runs only on a developer's machine, never in GitHub Actions, and no release waits on it. From `dashboard/`, `pnpm eval:live` runs every pinned model on every task, 8 trials each, and writes `evals/results/gate.json`, which lists every blocker against the floors in `evals/agent/metrics.ts`. Point `PLOYZ_EVAL_LAST` at an earlier run's `evals/results/summary.json` to also flag pass^1 drops. It needs Docker and signed-in `claude` and `codex` CLIs.

No-model agent replays are also local only. Nothing under `dashboard/evals` runs in GitHub Actions, and `rust-tests` skips the `ployz mcp` transcript replays. Run both before a release. From `dashboard/`, `pnpm sdk:eval`, then `pnpm eval:replay` replays the golden trajectories through the sidebar. It needs Docker and `cargo build -p ployz-testkit --bin ployz-fake-fleet`. `pnpm eval` runs everything under `dashboard/evals`, with live trials still skipped. From `core/`, `cargo nextest run -p ployz --run-ignored only -E 'test(/transcript_replays/)'` replays every agent tool transcript through `ployz mcp`.

When a soak runs the post-tag check on the draft, a request the soak supervisor hasn't acknowledged within 15 minutes fails the gate, and the draft stays unpublished. It never stays pending past that. See [Release phases](../../.agents/skills/soak/SKILL.md#release-phases) and its `post-tag-gate` script.

Before Publish, use the beta on real Machines through Cloud: enrol, deploy, attach a domain and certificate, and upgrade. There is no scripted qualification; when the informing cluster suite and those Machines disagree, the real Machines are the authority. Testkit bugs do not block a release.

## Release notes

Release notes build trust, and readers often hand them to an AI to judge whether Ployz is safe to use. Write them for that reader.

- Lead with what the release lets people do: benefits and new features first.
- Keep fixes generic, in one line such as "Reliability and safety improvements across Volumes, enrollment, upgrades and Server removal." Don't describe bugs one by one, and don't link bug issues.
- Have no Known issues section. Open bugs live in GitHub issues.
- Keep only what a user must act on to upgrade safely: the upgrade path (for example, first Server over SSH, then the rest through it), real breaking changes, and self-hosted Cloud's Postgres backup. State them calmly and briefly.
- Avoid alarming words such as critical, data loss, brick or freeze.
- Leave the Stable promise out of release notes. Say in the PR body how a change keeps it.
- End with the install lines and the Full Changelog link for the new tag.

## Move hosted Cloud after Publish

Hosted Ployz Cloud on np1 moves to every release right after Publish. The deploy config lives in the private `getployz/ops` repo; its `np1/README.md` has the commands.

1. If `dashboard/drizzle` gained migrations since the last release, take a PlanetScale backup first and wait until it shows `success`.
2. Merge a `getployz/ops` PR that sets `ployz-web` and `ployz-worker` to `ghcr.io/getployz/ployz-cloud:<tag>`.
3. On np1, copy `/root/ployz/compose.prod.yaml` to `compose.prod.yaml.<previous tag>`, copy the new file over it, then run `./deploy.sh compose.prod.yaml ployz-web` and then `./deploy.sh compose.prod.yaml ployz-worker`.
4. Check `https://ployz.dev`, `https://ployz.dev/api/health`, `https://dns.ployz.app/healthz` and `https://relay.ployz.dev/ping`, and that the worker is connected.
5. If anything is unhealthy, redeploy the previous release's compose file and stop.

Staging is deployed separately.

## What Publish does

`scripts/promote-release.sh` runs on `release: published`.

- Writes one-line pointer files (`v0.4.0`) on the `channels` branch: the tag's line pointer and the unscoped one (`stable` or `beta`). A stable tag also writes both `beta` pointers.
- A tag's line is `v1`, `v2`… from 1.0 on, `v0.4`, `v0.5`… for each 0.x minor from 0.4, and `v0` for 0.3 and older. Servers and Cloud read their own line's pointer, so `v0` stays with 0.3. Servers on 0.4.0-beta.6 or older still read `v0` and upgrade once by exact version.
- A pointer only moves to a higher semver tag. Publishing an older-line fix moves that line's pointers only; an older tag moves nothing.

Promotion runs one at a time. GitHub keeps only one waiting run, so publishing three releases in quick succession cancels the middle one's promotion: re-run any cancelled **Promote published release** run. Re-running is safe; pointers only move forward.

Channel updates use `GITHUB_TOKEN`. Publish then dispatches `ployz.sh`, which deploys `install.sh` plus the `channels` branch files to Cloudflare Pages.

## Install

```sh
curl -fsSL https://ployz.sh | sh              # stable
curl -fsSL https://ployz.sh | sh -s beta      # highest published release, beta or stable
curl -fsSL https://ployz.sh | sh -s 0.2.0     # pin
```

`stable` and `beta` are the only channels.

The installer reads the unscoped `https://ployz.sh/stable` (one line, `vX.Y.Z`) or `/beta` (`vX.Y.Z` or `vX.Y.Z-beta.N`). Missing or invalid channel files fail the install, including a prerelease on `stable`. Pins skip the channel fetch.

Artifacts stay on GitHub Releases. `ployz.sh` is the pointer plus CLI installer.

## Cloudflare

The repository's `.github/workflows/ployz-sh.yml` Direct-Uploads the staged site to the existing `ployz-sh` Pages project. Installer changes on `main` deploy immediately. Pointer updates deploy because Publish dispatches this workflow (`channels` has no workflow file, so a push there cannot). Production always uses `--branch=main`.

| URL | Body |
| --- | --- |
| `https://ployz.sh` | `install.sh` from this repo |
| `https://ployz.sh/stable` | `channels` branch file `stable` |
| `https://ployz.sh/beta` | `channels` branch file `beta` |
| `https://ployz.sh/<line>/stable` | `channels` branch file `<line>/stable` |
| `https://ployz.sh/<line>/beta` | `channels` branch file `<line>/beta` |

Needs repo secrets `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN`.

Apex and channel URLs must serve these bodies.

## Machine daemon

The unpublished `0.5.0-beta.1` trial is for fresh clusters only. Keep it off
published channels. A 0.5 Machine requires `body_v1` in `machine.json`.
A 0.4 or earlier daemon requires `body`. Neither release converts the other record.
On a Linux Server the bootstrap checks the disk with the signed daemon
before replacing the CLI. The installer and upgrade worker check under the
installation lock before changing an upgrade receipt. Direct preparation and
discard check before creating their own lock in the data directory.

On a nonempty disk, First Key setup and uninstall need an installed daemon
that can read the record. If the check fails, leave the record and keys in
place. Never rename the field to bypass a refusal.

The [release manifest](../crates/ployz-core/release-archives.txt) names the
two daemon archives `ployzd_v1_linux_amd64.tar.gz` and `ployzd_v1_linux_arm64.tar.gz`.
Never add a `ployzd_linux_*` alias to the archives or checksums. An installed
0.4 or earlier daemon looks up its own archive name in the signed checksums before it replaces
itself, even when the operator requests an exact version. The four CLI
archive names stay the same.

`ployzd install` on Linux installs or replaces a Machine daemon. It accepts `--version stable`, `--version beta`, or an exact version. A channel reads the daemon's own line pointer, `ployz.sh/<line>/<channel>` (such as `v0.5`), and keeps an installed daemon that is newer than the pointer. The requested version and any installed daemon must be on the installer's release line. An exact version can move a Machine backwards within that line. Use `--software-only` for ordinary replacement after the Machine has already been prepared. Setup downloads and verifies the CLI release's daemon as a temporary bootstrap, then that daemon installs the selected Machine release through this interface.

## Management transport

Each CLI archive contains `ployz`. Each daemon archive contains `ployzd`
and `ployz-uninstall`. Signed checksums cover all six archives. The iroh
management transport is in-process in the CLI, the daemon, and every native SDK
binding, so no helper is packaged and no extra systemd unit is installed.

Clients reach Machines through the Ployz-hosted Ployz Relay at `relay.ployz.dev`
([relay/](../relay/README.md)). It is deployed separately from these releases;
the hostname is a compiled constant in `ployz-core`.
