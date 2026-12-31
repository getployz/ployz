---
name: verify-server
description: Verify a Ployz feature on disposable real Machines. Use when a change alters what a Machine does (daemon, Docker, WireGuard, systemd, ZFS, service and volume moves, deploys, and CLI commands that change a Machine such as enroll, checkin, server rm or forget, and token revoke) and the question needs a real Cluster to answer. Skip it when the code never reaches a Machine (CLI output, parsing or copy, store, settings, docs, agent-tool or snapshot changes); focused tests and CI cover those.
covers:
  - core/crates/ployz-core/release-archives.txt
  - core/crates/ployz-core/src/release.rs: current_line, line, release_signature_comment, verify_release_checksums
  - core/crates/ployz-core/src/release_mirror.rs: RELEASE_MIRROR_VARIABLES, RELEASE_CHANNEL_VARIABLE, release_channel_url, release_mirrors
  - core/crates/ployz-testkit/src/release_key.rs: sign_release
  - core/crates/ployz/src/handlers/build.rs: build, build_under_rule
  - core/crates/ployz/src/handlers/build/rule.rs: Cluster
  - core/crates/ployz/src/handlers/debug.rs: volume_rpc, local_rpc, runtime_rows
  - core/crates/ployzd-api/src/daemon.rs: start
  - core/crates/ployzd-core/src/images.rs: DAEMON
  - core/crates/ployzd-core/src/installer/release.rs: public_keys, install_binaries
  - core/crates/ployzd-core/src/installer/mod.rs: install
  - core/crates/ployzd-core/src/installer/upgrade.rs: launch_worker, run_worker, work
  - core/crates/ployzd-core/src/machine/local_machine/backup.rs: schedule
  - core/crates/ployzd-core/src/machine/local_machine/rule_grant.rs: clients, lab_github, admit_rule_grant
  - core/crates/ployzd-core/src/observe/mod.rs: run
  - core/crates/ployzd-core/src/trace.rs: docker
  - core/crates/ployzd-volplugin/src/faults.rs: FaultPoint, check
  - core/scripts/artifacts.py
  - core/scripts/verify-cluster
  - core/scripts/verify/
  - dashboard/scripts/verify/fake-github.ts
  - dashboard/scripts/verify/up.sh
  - dashboard/scripts/verify/worker.sh
removed:
  - core/crates/ployz-store/src/lib.rs
  - core/crates/ployz/src/handlers/project.rs: new
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify a server feature

Run from `core/`, on the Linux development host or a Mac. A Mac runs Boat only, and needs `zig` and `cargo-zigbuild` (`brew install zig`, `cargo install cargo-zigbuild`) to build `ployzd` for the x86_64 Linux sandboxes; it builds `ployz` for itself and fetches release CLIs for macOS. For Incus, SSH to the Linux host and run the same commands there. `up` boots one Machine. Pass `--machines N` only when a check needs N distinct Machines, for example a move that needs a source and a target, or a refusal that needs a Machine holding no copy, and name that check in your evidence. An Incus VM costs 2 GiB of RAM and two vCPUs on a host that other sessions share; a Boat sandbox costs one of the account's daily starts and its run time. Choose the checks from the feature being implemented; the helper provides the environment. Read `DESIGN.md` and the relevant `../docs/user/` behavior before choosing expected outcomes.

```mermaid
flowchart LR
    Agent[Agent verifying a feature] --> Helper[verify-cluster]
    Helper --> Build[Compile checkout binaries]
    Helper --> Provider[Provider: Incus VMs or Boat sandboxes]
    Build --> Enroll[Install when needed and enroll]
    Provider --> Enroll
    Enroll --> Cluster[Disposable real Machines]
    Helper --> Evidence[Per-run evidence retained after cleanup]
```

## Choose a provider

Use Boat, the default, for every run, long ones included. A short run fits the sandboxes' one-hour auto-stop: one `up`, the checks for the feature, then `down`. A run expected to keep its Machines past an hour extends each sandbox up front with `boat extend`; see [Long runs and stopped sandboxes](#long-runs-and-stopped-sandboxes). Don't ask before a long Boat run.

Use Incus, with `--provider incus`, only for what Boat can't model: a Machine with less than 4 GB of RAM, custom IPv6 or router networks, and distros Boat lacks. A Boat sandbox is Ubuntu 24.04 with 4 GB and a 69 GB disk. Read `free -g` and `scripts/verify-cluster ls` before an Incus run, since its VMs share this host.

Use AWS, with `--provider aws`, when Boat's starts run out or its IPv6 misbehaves. Each Machine is a spot `t3.micro` (2 vCPU, 1 GiB, enough when the check runs no builds) with EC2's default 8 GiB root, or 24 GiB when the run boots a release or `main` daemon, which may keep 10 GiB of the root free. It runs in eu-north-1 under the `ployz-verify` profile, and falls back to on-demand when spot has no capacity or quota. When every Machine runs the checkout daemon, it is IPv6-only, with no IPv4 at all, and that daemon pulls its own ghcr.io images through ployz.sh; a run that boots a release or `main` daemon gives each Machine a public IPv4 too, since those builds may predate that. `PLOYZ_VERIFY_AWS_IPV4=1` or `0` forces either way, and an IPv6-only run needs this host to have an IPv6 route, which `up` checks first. One `up` launches up to 256 Machines in a few batched calls, on spot until the quota refuses and then on-demand. The AMI holds only Docker and Ubuntu's cached ZFS packages, from `scripts/verify/prepare-aws.sh`, so every Machine runs the real `ployzd install --storage zfs` with the daemon under test; a checkout installs the newest beta that way and then replaces its binaries. Workload images aren't cached, so a check pulls them. The first run of a recipe bakes the AMI for a few minutes; later runs are ready in about two minutes, and AWS has no daily start limit. Each instance powers off, which terminates it, four hours after it boots, pushed out again while `verify-cluster` commands keep using the run, so an abandoned run still ends; `down` terminates it at once. `PLOYZ_VERIFY_AWS_TYPE` (`PLOYZ_VERIFY_AWS_FOUNDER_TYPE` for machine-1 alone), `PLOYZ_VERIFY_AWS_DISK_GIB`, `PLOYZ_VERIFY_AWS_REGION`, `PLOYZ_VERIFY_AWS_PROFILE` and `PLOYZ_VERIFY_AWS_TTL_MINUTES` change those defaults. `--bare` works on AWS too, but `--bare` with `--cloud` needs Boat, and `--cloud` is unproven on AWS.

## Launch and doctor

Choose `stable` for dashboard or client work against a published daemon. Use `checkout` when the feature changes daemon behavior; use `beta` or an exact version when that is the required baseline; `main` fetches main's CI build instead of compiling (it can't mix with `checkout`). `stable` and `beta` resolve on the checkout's release line, `ployz.sh/<line>/<channel>` (`v0.5` for 0.5.x). A line with no release yet has no channel, and `up` refuses with "ployz.sh/v0.5/stable names no release"; pass an exact version, such as `--daemon 0.4.6`. Each Machine can run its own daemon: `--daemon` takes `[MACHINE=]SOURCE` and repeats. A bare source sets every Machine and a named one overrides it, so `--daemon checkout --daemon machine-2=0.2.3` runs machine-1 on this checkout and machine-2 on the 0.2.3 release.

```bash
run=$(scripts/verify-cluster up --daemon stable)
scripts/verify-cluster doctor "$run"
```

`--daemon checkout` is the command's default; it builds and installs this checkout's runtime. `PLOYZ_VERIFY_CARGO_ARGS` appends to that `cargo build`; `PLOYZ_VERIFY_CARGO_ARGS="--features ployz/verify-faults,ployzd/verify-faults"` builds the fault hooks and `ployz debug volume-rpc` that Volume switch verification drives. `PLOYZ_BUILD_LOCK=<file>` makes that build, and the dev SDK build a dashboard `up.sh` runs, wait for a flock on the file and hold it only while compiling. The machine already runs only two harness builds at once, so set it only when a group of worktrees must build one at a time, and never wrap `up` in `flock`, which holds the lock through boot and enrollment. `python3 scripts/artifacts.py slot <command>` runs any other compile, such as `cargo nextest`, in one of the same two slots. When every Machine boots the same release, the run skips daemon compilation; on Incus it also boots that release's cached image and skips per-Machine binary uploads and installation, while Boat (whose bake holds 0.2.4) and AWS still install the release on each Machine. A mixed run boots the shared base image and installs each Machine's daemon. Channel selection resolves to an exact version, recorded per Machine in the manifest. When every Machine runs the same release, `up` fetches that release's CLI the same way and it enrolls and drives the run, since this checkout's CLI asks for wire, such as `ployz.serving.routes.live.v1`, that an older daemon cannot serve. Checkout, main and mixed runs use this checkout's CLI; a mixed run's release daemons may refuse it, and `up` says so. `update` picks the CLI again from the new daemons.

`up` returns an absolute manifest path on stdout. Each invocation creates a separate cluster, SSH credentials, CLI context, Config Store and application workspace. The manifest records each Machine's daemon source, version and binary hashes, and the run's artifact hashes and timings. Boat is the default provider: each Machine is a Boat sandbox, so a run uses no RAM or disk on this host; see [Boat sandboxes](#boat-sandboxes). `--provider incus` runs each Machine as an Incus VM on this host instead; its image, bridge and VM commands stay in `scripts/verify/incus.py`.

The first run for an image recipe prepares Ubuntu with Docker, real ZFS, Caddy and the scenario workload images (nginx, Postgres, Alpine, whoami), so checks do not pull them from Docker Hub. Later runs boot clones with cached dependencies. Published daemons and their systemd units stay installed in release images; checkout runs install their own binaries and units. The host CLI drives both and reads each Entry Machine over SSH. Machine identities are created after cloning. Compilation overlaps image preparation and VM boot; installation and enrollment wait for the required binaries. Phase timings overlap; `total` records elapsed startup time.

A checkout daemon still pulls the images `core/crates/ployzd-core/src/images.rs` pins, and main publishes them only after a merge. When a PR changes an image's source, publish it from the branch (`gh workflow run <workflow> --ref <branch>`), pin that digest, and prove the change on what the Machines pull.

`doctor` checks Docker, ZFS, active services and each Machine's running daemon hash and version. Each Entry must list exactly the expected Servers up and agree on their subnets. The listed keys must match each Machine's live WireGuard key, and each kernel must have exactly the other Machines as peers. This check does not prove DNS or ingress works. Run it before driving and after an unexpected failure. A deliberate fault can make doctor fail; restore that fault or start a fresh run before continuing unrelated checks. Doctor knows only the manifest's selections, so it refuses a Machine whose daemon you installed by hand, as in [Roll one Server](#roll-one-server). On such a cluster, run the per-Entry check doctor runs inside, once for each Machine: `scripts/verify-cluster cli "$run" -- --json --connect ssh://<ssh> server ls`, with `<ssh>` from that Machine's `ssh` in the manifest, and check every view lists the same Servers up.

A committed enrollment can return a startup follow-up failure. The helper retains that failure in `setup_follow_up_errors`, checks readiness for up to 30 seconds and completes the public ingress recovery command. It reports setup failures in stderr and evidence; inspect and report these when enrollment itself is the feature under verification.

## Add a joining Machine

`add` boots one more Machine into a ready run and enrolls it into the run's Cluster, the way `up` enrolls a later Machine: `server add` over SSH, through Cloud on a `--cloud` run. Use it to check what a Machine that joins an existing Cluster catches up on, such as a Global deployed before it joined.

```bash
new=$(scripts/verify-cluster add "$run")                  # prints machine-3, then machine-4, …
scripts/verify-cluster add --roles ingress "$run"         # only the ingress role; from builds, services, ingress
scripts/verify-cluster add --region eu "$run"             # passes server add --region
```

The new Machine runs machine-1's daemon from the run's artifacts, so `add` builds nothing; run `update` first to change it. `add` then waits until `doctor` passes on every Machine, or, while `power off` has stopped one, until the new Machine lists itself up; its Ingress Proxy may then wait for `server set <name> --accepts-ingress=true` after `power on`, as `add` says. On Boat it launches a fresh sandbox at one start rather than claiming from the pool, since a parked sandbox can share a Boat node with a Machine the run holds. On failure `add` deletes the new guest and leaves the manifest as it was, and the next `add` takes the next name; if enrollment had committed, the Cluster may still list the failed Machine. `add` refuses `--bare` runs and runs that enrolled a release Machine on the checkout daemon.

## Drive the feature

`cli` runs the command as you, so from an agent session the CLI asks for `--why "<goal>"` before the subcommand, as on any machine. `up`, `add` and the harness's own enrollment, device approval and pinning run with agent detection off and need none.

```bash
scripts/verify-cluster cli "$run" -- --json server ls
scripts/verify-cluster cli "$run" -- project new verify
scripts/verify-cluster cli "$run" -- service add web --image nginx:1.29-alpine
scripts/verify-cluster cli "$run" -- deploy
scripts/verify-cluster cli "$run" -- --json ps
scripts/verify-cluster exec "$run" machine-1 -- zpool status
scripts/verify-cluster exec "$run" machine-2 -- journalctl -u ployz --no-pager -n 100
```

`project new` refuses for now ("isn't available yet"). Until it returns, pass `--project verify` to the first `service add`; later commands default to the only Project. `ps` refuses `--project` and `--env` for the same reason, while `deploy` takes both.

Managed Volumes work on every run. A deploy won't make a new one: it refuses with "This Patch would make new Managed Volumes; add each one to a Server first". `ployz volume add <name>` makes the Volume and starts the Service that mounts it. Enrollment says `--storage none` only because `--no-install` requires it; the image already ran the real installer with `--storage zfs`. As on a real Server, the daemon creates the file-backed `ployz` Machine Pool under `/var/lib/ployz-machine-pool` when the first managed Volume deploys. Do not create a pool yourself. An Incus Machine's 24 GiB root disk bounds the Pool. With `--provider incus`, pass `--memory` and `--disk` to `up` with Incus sizes, such as `--memory 4GiB --disk 40GiB`, when a check needs a larger Volume or workload; a Boat sandbox already has 4 GB and a 69 GB disk. The Incus defaults are 2 GiB of RAM and a 24 GiB disk. The manifest records both under `provider_state`, so `update` and `power on` keep them. Larger VMs take more of the shared host, so size them only for the check that needs it.

Use `cli` for product actions; it isolates ambient Ployz credentials and runs in the manifest's sibling `workspace/`. Use `exec` for diagnostics or faults inside a selected Machine. Arguments are passed directly; use `-- bash -ec '...'` when a shell is needed. Both commands capture stdout, stderr and exit status and return the underlying command's status. Read the current CLI's `--help` for the feature's actual interface. Their own flags go before the manifest: `cli --timeout 900 "$run" -- …`. After it, they reach `ployz`, which rejects them with only "For more information, try '--help'". `--timeout` defaults to 300 seconds, too short for a forget or a deploy that waits on an approval.

`cli` gives the command no TTY and prints its output only when it exits. A deploy whose plan needs a yes, such as one that removes a Service, refuses without one, so pass `--yes`: `cli --timeout 900 "$run" -- deploy --project <p> --env <e> --yes`. On a `--cloud` run the dashboard's Deploy of an Environment that needs a signature asks for a passkey the Servers trust, which the seeded owner's isn't, so drive those deploys through `cli`. `cli` acts as the seeded owner's approved device, which signs them.

Wait for a state with `wait`, never with `sleep N` or your own loop. It repeats a `ployz` command, or with `--machine` a command on that Machine, every half second until it exits 0 and its stdout matches `--match`, then prints that output and the seconds it took. It exits 1 at `--timeout`, 300 seconds by default, with the last output:

```bash
scripts/verify-cluster wait --match '"membership": ?"up"' "$run" -- --json server ls
scripts/verify-cluster wait --machine machine-1 --timeout 60 "$run" -- systemctl is-active ployz
```

Select checks that can expose the feature's failures. For a ZFS migration, run a stateful workload with durable numbered writes and an external request trace, trigger the actual migration, then compare acknowledged writes with destination data and measure the outage. Exercise relevant transfer interruption, destination capacity, startup and retry cases against the intended contract. Report observed downtime; a migration that finishes does not alone prove minimal downtime. A recipe for a feature still being implemented comes from its requirements and current interface.

## Faults and the ack probe

```bash
scripts/verify-cluster probe "$run" db &        # numbered inserts into Postgres Service db; --user and --database default to postgres
probe=$!
scripts/verify-cluster power off "$run" machine-1
scripts/verify-cluster power on "$run" machine-1
scripts/verify-cluster partition on "$run" machine-2
scripts/verify-cluster partition off "$run" machine-2
scripts/verify-cluster runner kill "$run"       # --cloud runs only
scripts/verify-cluster runner start "$run"
kill "$probe"; wait "$probe"                   # prints the report; exits 1 when an acknowledged id is lost
```

`power off` cuts the VM's power with no shutdown, so unflushed writes are lost as on a real power failure. `power on` boots it and returns once Docker and `ployz` are active; it fails if the Machine's address changed. `partition on` drops the Machine's traffic with every peer's address, which carries WireGuard and so the whole mesh. The host can still reach the Machine, so `exec`, `cli --connect` and Cloud keep working. The rules do not survive a reboot. Each action is idempotent.

`runner kill` sends SIGKILL to the Inngest worker that the dashboard of a `--cloud` run started. Inngest keeps its function runs, and a step the worker was running is retried after a worker connects again. `runner start` starts the worker again with `../dashboard/scripts/verify/worker.sh` and waits until it connects.

`probe` streams `INSERT … RETURNING id` through `ployz exec -T <service> -- psql` into table `ackprobe`, 200 per second by default (`--rate`). Postgres's default `synchronous_commit=on` holds a commit's reply until the commit is durable. An id counts as acknowledged only after psql prints its row, and each one is logged with its time in `evidence/ackprobe-<service>-<time>.jsonl`. A session that dies or waits longer than `--stall` seconds is replaced, and the ids it left in flight are not retried, so they count as unknown. Each new session runs through `ployz exec`, so it reaches the Service on whichever Machine runs it now. On SIGINT or SIGTERM the probe reads the table back from the current writer and prints one JSON report: `lost` lists acknowledged ids missing there, and `longest_gap_seconds` with `longest_gap_between` gives the longest wait between two acknowledgements, a measure of downtime. While the writer is unreachable a session hangs until `--stall` ends it, so the gap can overstate the outage by up to `--stall` (2 s by default) plus one reconnect through `ployz exec`. A new session gets 15 s to answer its first query before it is replaced, so a reconnect that hangs while the writer comes back can add up to 15 s more.

On a `--cloud` run, `cli` is the seeded owner's device: before the first Server enrolls, `up` signs the run's CLI in as the seeded owner and approves that sign-in with the seed's session, so the first Server takes its device key as its first key. Once that Server enrolls, `up` approves the device on it over SSH, where it reads already approved, and pins the Cluster. Every later Server joins from that device, which signs its join approval; `add` does the same. `probe` and every `cli` command run as it, `ployz exec` and `port-forward` included, such as `cli "$run" -- exec -T db -- psql -U postgres`. `--device` is still accepted and changes nothing once the device is approved. `PLOYZ_VERIFY_TRUST_PASSKEY=<code>` founds the Cluster trusting that passkey instead of none. If the approval fails, `up` says so and carries on without it, and then `probe` refuses.

The probe covers one Postgres Service on a Managed Volume. It doesn't cover Docker volumes, other stateful Services, or the first deploy after a heal, so a fault row varies the Volume kind and checks the deploy that follows.

A fault row records when the fault started and the peer's state (up, suspect or down) when the check acts, and repeats the check in each state window. A pass that arrives only after a background timeout, such as suspect turning Down or retries running out, is a finding, not a pass.

After correcting the implementation, keep the Machines and their data while updating binaries. `update` keeps each Machine's daemon source; a channel is resolved again:

```bash
scripts/verify-cluster update "$run"
```

On a `--cloud` run, `update` also rebuilds the dashboard's native SDK when a core source is newer than `core/crates/ployz-sdk/ployz-sdk.node`, restarts the Cloud runner so it loads the new one, and prints `rebuilt the native SDK and restarted the Cloud runner`. No line means the SDK was current.

`update` takes the same `--daemon [MACHINE=]SOURCE` choices, and Machines it does not name keep their source. `scripts/verify-cluster update "$run" --daemon checkout` moves a release cluster to the modified daemon; `--daemon machine-2=0.2.3` moves only machine-2, downgrades included. Either way `update` restarts every Machine's daemon, not only the one named. A "rolling" upgrade driven through `update` is therefore a cluster-wide restart at each step: a harsher test than a real roll, and not a model of one. Say so in its evidence, and use [Roll one Server](#roll-one-server) for a real one. To make a given Server the Entry Machine for a command, pass `--connect ssh://root@<sandbox>` with the run's `private/id_ed25519` loaded in ssh-agent.

## Roll one Server

A genuine roll replaces the daemon on one Machine while every other daemon keeps running, as a user upgrading Servers one at a time does. It is the install step of `verify-cluster` run on that Machine alone. `server upgrade` can't do it for a plain checkout build, since daemons verify upgrades with the release key; to prove the upgrade worker itself, see [Self-upgrade through a local mirror](#self-upgrade-through-a-local-mirror). The checkout daemon is in `artifacts/ployzd` and `artifacts/ployz-uninstall` beside the manifest whenever the run built one; a `--cloud` run on a release builds it to enroll, unless the checkout is that release's tag.

```bash
dir=$(dirname "$run") m=machine-1
for b in ployzd ployz-uninstall; do
  scripts/verify-cluster exec "$run" $m -- sh -ec 'install -d /opt/ployz-roll; cat > /opt/ployz-roll/$1; chmod 755 /opt/ployz-roll/$1' push $b < "$dir/artifacts/$b"
done
scripts/verify-cluster exec "$run" $m -- bash -ec '
systemctl stop ployz.socket ployz.service ployz-volume-plugin.socket ployz-volume-plugin.service
systemctl stop ployz-observe.service 2>/dev/null || true
for b in ployzd ployz-uninstall; do install -m 755 /opt/ployz-roll/$b /usr/local/bin/$b.next; mv /usr/local/bin/$b.next /usr/local/bin/$b; done
ployzd install --version "$(ployzd version)" --install-only
systemctl daemon-reload
systemctl enable --now ployz.socket ployz-volume-plugin.socket ployz.service'
```

The recipe rolls to a daemon that starts its own observer, such as the checkout. A release that keeps `ployz-observe.service` in `/etc` also needs that unit enabled, as `install()` does. After each Machine, record:

- its running daemon's hash, `sha256sum /proc/$(systemctl show ployz -p MainPID --value)/exe`;
- every other Machine's `systemctl show ployz -p ActiveEnterTimestamp`, unchanged since before the step, which proves the roll touched one daemon;
- each Entry's `server ls` and Cloud's, as in [Launch and doctor](#launch-and-doctor), since `doctor` now refuses;
- a deploy through Cloud whose change every replica shows.

The same steps without the binary swap restart the old daemon one Machine at a time. Run that first as the baseline: numbers from another run are too noisy to compare.

Measure the gap two ways. `probe` gives lost acks and a gap that includes its own `ployz exec` reconnect, so it shows about 3 to 5 seconds at every daemon restart, even on Servers that don't host the database. An in-cluster writer measures Postgres itself, like for like across releases. Its Service sits beside a Postgres Service `db` that accepts user `postgres` without a password (`db.env.POSTGRES_HOST_AUTH_METHOD=trust`) and inserts about 20 rows a second over Internal DNS:

```bash
scripts/verify-cluster cli "$run" -- service add writer --image postgres:18
scripts/verify-cluster cli "$run" -- set "writer.startCommand=sh -c 'until pg_isready -h db -U postgres -q; do sleep 1; done; psql -h db -U postgres -qc \"create table if not exists ack(id bigserial primary key, t timestamptz default now())\"; while :; do (while :; do echo \"insert into ack default values returning id;\"; sleep 0.05; done) | psql -h db -U postgres -At 2>&1 | while read l; do echo ACK \$(date +%s.%N) \$l; done; echo SESSION-END \$(date +%s); sleep 1; done'"
scripts/verify-cluster cli "$run" -- deploy writer
```

Find its Machine with `cli "$run" -- --json ps`, read its log there with `docker logs $(docker ps -q --filter name=^writer)`, and the table with `cli "$run" -- exec -T db -- psql -U postgres -At -c 'select id from ack'`. Count only `ACK <time> <id>` lines whose id is a number; psql's `INSERT 0 1` tags and errors get the `ACK` prefix too. A numeric id missing from the table is a lost write, and the longest step between consecutive numeric `ACK` times is the gap. Report both measures with the baseline's beside them.

A release CLI, such as N-1's, reaches a `--cloud` run's Cloud by signing in with `ployz login` in its own `PLOYZ_CONFIG`, with `PLOYZ_CLOUD_URL` from the manifest's `cloud.url`, approved with `PLOYZ_BIN=<that ployz> ../dashboard/scripts/verify/cli-as.sh ada <dir>`. Its device is approved on no Server until you run `ployz device approve` over SSH.

## Fault builds

A fault build reads its armed fault from `/run/ployz/fault` on every check, so a check arms one by writing that file on a Machine and disarms it by removing the file, with no restart. A daemon refuses to start when the file holds something that is not a fault point. The points are `delay-rpc:<verb>:<secs>`, `kill-daemon:<verb>`, `unanswered`, `leak-memory:<mib-per-sec>`, `slow-fsync:<ms>` and `slow-docker:<ms>` (`core/crates/ployzd-volplugin/src/faults.rs`); `PLOYZD_FAULT_FILE` moves the file. `leak-memory` is read only when `ployz-observe` starts, and leaks in that process, not in `ployzd`. `slow-fsync` parses but nothing calls it, so arming it changes nothing. A verify-faults build also adds `ployz debug local-rpc` and `ployz debug runtime-rows`, and reads `PLOYZ_VERIFY_BACKUP_SCALE`, which divides the backup schedule.

## Self-upgrade through a local mirror

A `verify-faults` daemon also trusts `ployz_testkit::release_key`, whose secret (`[7; 32]`) is public, so `ployz server upgrade` runs its real worker (download, minisign and checksum checks, swap, restart) against a release this host serves. Boot with `PLOYZ_VERIFY_CARGO_ARGS="--features ployzd/verify-faults"` and `--provider incus`. Build the target by bumping `version` in `Cargo.toml` and `Cargo.lock` to a later version on the same line, then `cargo build --locked -p ployzd -p ployz --features ployzd/verify-faults`, and revert the bump. Lay the mirror out as `releases/download/v<version>/` holding `ployzd_v1_linux_amd64.tar.gz` (`ployzd` and `scripts/uninstall.sh` as `ployz-uninstall`), `ployz_linux_amd64.tar.gz`, `checksums.txt` and `checksums.txt.minisig`, plus `<line>/beta` (for example `v0.5/beta`) containing `v<version>`. Sign it as `ployz_testkit::release_key::sign_release` does: a legacy `Ed` minisign signature with key ID `ployztst` and trusted comment `ployz v<version>`. Release downloads are HTTPS-only. Serve the mirror over TLS on the run's bridge address (`sudo incus network get pv<run> ipv4.address`), using a throwaway CA that each Machine trusts through `/usr/local/share/ca-certificates`. Point the daemon at it with a `ployz.service.d` drop-in that sets `PLOYZ_GITHUB_URL`, `PLOYZ_FALLBACK_URL` and `PLOYZ_CHANNEL_URL`, then restart. The worker inherits them. Upgrade one Server per `server upgrade` call. Record each Machine's `/proc/<pid>/exe` hash and `NRestarts`, plus each Entry's `server ls`. `doctor` then refuses, as after [Roll one Server](#roll-one-server).

## DNS soak

```bash
scripts/verify-cluster dns-soak start "$run" machine-1 --workload <container>
scripts/verify-cluster dns-soak stop "$run" machine-1
```

`start` resolves `--name SERVICE.NAMESPACE.internal`, a deployed Service (`dns-api.app.internal` by default), on the Machine's Internal DNS over UDP, over one persistent TCP connection and over a TCP dial per query, and with `--workload` also through `127.0.0.11` inside that container, until `stop`. `stop` writes `evidence/dns-soak-<machine>.json` and exits 1 on any lost lookup. Run a fault or an upgrade between the two.

## Fault scripts

`scripts/verify/faults/` holds faults that need no fault build, so they work on release daemons too. Copy a script, with `unproxy.sh` for the proxies, to the Machine as below and run it as a transient unit:

```bash
for s in plugproxy.py unproxy.sh; do
  scripts/verify-cluster exec "$run" machine-1 -- sh -ec 'install -d /run/ployz-faults; cat > /run/ployz-faults/$1' push $s < scripts/verify/faults/$s
done
scripts/verify-cluster exec "$run" machine-1 -- systemd-run --unit plugproxy python3 /run/ployz-faults/plugproxy.py list
scripts/verify-cluster exec "$run" machine-1 -- systemctl restart ployz-volume-plugin.service
# Run the check, then undo the fault.
scripts/verify-cluster exec "$run" machine-1 -- sh /run/ployz-faults/unproxy.sh plugproxy /run/docker/plugins/ployz.sock
scripts/verify-cluster exec "$run" machine-1 -- systemctl restart ployz-volume-plugin.service
```

- **Hung Docker volume listing.** Run `hangplug.py` as unit `hangplug` on the holder, then `touch /run/hangplug-hang`. It is a fake legacy Docker volume plugin whose `VolumeDriver.List` hangs, so `time docker volume ls` takes about 15 seconds there while `docker ps` answers at once. Docker can join a deploy's listing to a call already in flight, and the deploy then answers inside its 10-second read. Count a deploy as under the fault only when it prints `volumes: target Machine RPC timed out` for the holder. Undo with `rm /run/hangplug-hang` alone, and leave the unit running until `down`. Docker keeps a legacy plugin it found until dockerd restarts, so stopping the unit or removing its socket brings back the same 15-second stall.
- **Failed ployz plugin listing or inspect.** Run `plugproxy.py list` or `plugproxy.py get <volume>` as unit `plugproxy`, then `systemctl restart ployz-volume-plugin.service`. Docker holds a keep-alive connection to the plugin, so the proxy sees nothing until that restart; restarting `ployz.service` doesn't touch the plugin, and the socket unit keeps its listener. `list` fails the whole listing, so every Managed Volume on that Server reads as failed. Docker still lists the Volumes it already knows and reports the failure only in the API's `Warnings` (`list ployz: injected list failure`), which `docker volume ls` doesn't print; read it with `curl -s --unix-socket /var/run/docker.sock http://d/volumes`. `get` fails one Volume's inspect, and Docker then drops that Volume's labels, so a later deploy refuses it; use it only on a Volume you can discard. A Docker volume has no per-volume inspect, so `get` reaches only Managed Volumes. Undo with `unproxy.sh plugproxy /run/docker/plugins/ployz.sock` and the same restart.

Disarm a socket proxy before restarting the plugin's socket unit on that Machine. A restart binds a new real socket at the path, and `unproxy.sh` would then move a stale `.real` over it. `/run` empties at reboot, so `power off` and `down` drop every script.

## Evidence and cleanup

Every helper command saves its argv, exit code, duration, stdout and stderr beside the manifest in `evidence/`. Save client traffic traces, feature-specific assertions and any additional proof there too. Capture each Entry Machine separately when replicated observations matter. Name the behavior exercised and report failures or untested cases precisely. A fix proof cites the manifest's `revision`, the checkout commit it built, which must equal the PR head, and lists every case it skipped or cut. A coordinator rejects a proof that lacks either. A `--cloud` fix proof also shows `dashboard/.verify/run/sdk.log` fetching or building the SDK for that head, never `stale main@`; `up.sh` builds it exact for real Servers, and `SDK=exact core/scripts/build-cloud-sdk.sh` builds it by hand.

```bash
scripts/verify-cluster down "$run"
```

On Boat `down` returns once the evidence is saved and removes the Machines in the background, logged to `evidence/down.log`. `ls` shows the run as `removing` until they are gone, or `removal failed`, which a second `down` retries. `down --wait` returns only once they are gone; use it when the next step needs the Machines or their Boat starts back. Run cleanup after failed attempts as well as successful verification. It collects journals, ZFS and WireGuard state where reachable, deletes only this run's provider resources and private credentials, and retains the manifest and evidence. Confirm the evidence remains after teardown. Shared prepared images and the storage pool remain cached.

The Incus host needs KVM, passwordless sudo, Python 3, Rust, OpenSSH, Incus, QEMU/OVMF and btrfs-progs (`mkfs.btrfs`). The backend uses the shared `ployz-verify-btrfs` pool, a 100 GiB loop-backed btrfs pool that its first run creates. The launch preflight counts free space as the smaller of the pool's and the host filesystem's under the loop file. btrfs clones each VM root from the pool's copy of the image; a directory pool unpacks the whole image per VM. Loop-backed ZFS made complete VM startup slower on this VM. Set `PLOYZ_VERIFY_INCUS_POOL` before launch to use another existing Incus pool; the manifest binds subsequent commands to that pool. Prepared images and the first pool import are shared cache costs. Agents may install missing development dependencies under this VM's environment instructions. Docker's host forwarding rules can block guest networking; the Incus backend adds and removes rules scoped to this run's bridge. The lab enrolls standalone by default.

## Shared host

`up` refuses to launch when the host cannot hold the new Machines. It counts each running guest's memory limit as promised, because guests grow to their limit and earlyoom then kills QEMU. The refusal lists every run with its owner. It does not wait; retry after runs end, or down your own. `PLOYZ_VERIFY_MEMORY_RESERVE` and `PLOYZ_VERIFY_DISK_RESERVE` override the headroom kept free (a tenth of RAM, and a twentieth of the disk that backs the pool; for a loop-file pool that is the host disk).

```bash
scripts/verify-cluster ls                      # every run on the host: owner, age, Machines, RAM, checkout; --json adds the Boat pool
scripts/verify-cluster reap                    # dry run: what would be removed and why
scripts/verify-cluster reap --yes              # remove the runs marked remove
scripts/verify-cluster reap <run-id> ...       # consider only these runs
```

Each run records its checkout, manifest, creation time, agent session and owner process in the manifest and on its Incus project. `reap` removes runs whose checkout or manifest is gone or that are older than `--older-than` hours (24). It keeps a run whose owner process still lives unless `--force`. To remove one of your own runs whose manifest you lost, pass `<run-id> --older-than 0 --force --yes`.

When `cli`, `exec`, `probe` or `doctor` finds a Machine stopped that `power off` did not stop, it exits 75 and prints an infrastructure failure, not a product result. The message names the killer QEMU logged (usually earlyoom; `sudo journalctl -u earlyoom` shows why) and the `power on` line that restarts the Machine. Rerun the check after restarting; do not report it as a feature failure. A Machine that `power off` stopped is not an infrastructure failure: `cli` and `probe` return the product's result, and `doctor` or `exec` on that Machine exit 1 with the same restart line.

## Boat sandboxes

```bash
run=$(scripts/verify-cluster up --machines 3)
```

By default `up` runs each Machine as a small Boat sandbox (2 vCPU, 4 GB, 69 GB disk) cloned from a baked `ployz-verify-boat-<hash>` snapshot (see below), so it uses no RAM or disk on this host. Every command after `up` takes the same manifest and behaves as with Incus. The host needs the `boat` CLI on `PATH` (override with `BOAT_CLI`), logged in with a key that may create, read, exec, stop and delete its own sandboxes, and read, write and remove snapshots. Without it `up` fails and names `--provider incus`. `--memory` and `--disk` are refused unless `--provider incus` is given. `up` checks `boat limits` first and refuses a run that exceeds the active-sandbox headroom, or that the start budget cannot cover: one start per Machine this minute, and twelve per Machine this hour and day for relaunches off a node that a peer uses or that has no public IPv6. A create that still hits the limit waits 15 seconds and retries.

The host reaches each sandbox over root SSH at its IPv4 `sshEndpoint`; Machines peer over their public IPv6 addresses. Many Boat nodes now hand out private `fdb0:` addresses that no other node reaches, so a run with two or more Machines refuses those nodes, parked or fresh, and launches again; a one-Machine run takes them, enrolls with no public IP, and can't take a peer through `add`, so launch with `--machines 2` when a check adds one. A sandbox's only IPv4 is private behind the Boat node's NAT, so `up` sets each Server's public IP to its IPv6, the address Cloud's ingress probe and generated domains must reach; the daemon's own lookup would find the node's shared IPv4, where port 80 is closed. The first `up` of a recipe bakes `ployz-verify-boat-<hash>` from `ployz-verify-024` once: it pulls the scenario images, installs zstd and wireguard-tools and authorizes a bootstrap key kept in `~/.cache/ployz/verify/boat/bootstrap`. A Boat snapshot drops images no container uses, so the bake leaves one created, never started `ployz.verify.hold=1` container per image; leave them. The hash covers the snapshot, the bake script, the image list and the bootstrap key, so changing any of them bakes again, and the next bake first removes all but the newest two older bakes. It removes only bakes listed in `~/.cache/ployz/verify/boat/bakes.ledger`, which records the bakes this host made, and never one a live run in that directory uses. Later runs clone the bake, pull nothing and push only the checkout binaries, zstd-compressed. Boat turns UFW back on in every clone, so each Machine's start disables it again; without that, ingress on 80 and 443 times out. Boat's restore also replaces Docker's `volumes/metadata.db` under the running dockerd, which would drop every Volume's labels at the next reboot (#3384), so each start waits for the restore's hydration and then restarts Docker. After hydration Boat still re-creates the bake's images and holders, which on a slow node saturates the disk for minutes, so each start, pool or not, also waits for every holder to return (up to two minutes) before installing. A warm three-Machine `up` takes about 50 seconds: about 22 to boot and install, the rest enrolling the Machines one after another. Each new sandbox costs one of the account's starts (`boat limits --all` shows what is left), as does each relaunch off a node the run can't use; a sandbox reused from the pool (below) costs none. `PLOYZ_VERIFY_BOAT_AVOID_NODES` takes a comma-separated list of suspect Boat nodes, each by its IPv4 (the host of a sandbox's `sshEndpoint`) or any IPv6 in its /80; `up` claims no parked sandbox on them and relaunches any new one that lands there, at a start each. Unset, placement is unchanged. Drive every check you need on one run rather than one run per check. Parallel `--cloud` runs from one checkout share its dashboard, so run them one at a time. `power off` resets the guest with sysrq after disabling the Ployz and Docker units, so the sandbox keeps its address, as `incus stop --force` does. Sandboxes carry a one-hour auto-stop (`PLOYZ_VERIFY_BOAT_TTL` in seconds), and a `verify-cluster` command that takes the manifest renews it to a full hour once half of it has passed, so a long suite keeps its Machines while an abandoned run stops within the hour. Each run records its sandbox ids in `~/.cache/ployz/verify/boat/<run>.json`, which `ls` and `reap` read; `down` deletes or parks only those ids. When the key lacks `sandbox.delete-own`, `down` stops each sandbox instead, keeps it in that file and says so.

`down` reuses healthy sandboxes rather than deleting them. It resets each one to its bake, then reboots it in place, which costs no start. Reset stops and removes what ployz and the run made: units, containers other than the holders, volumes, networks, zpools, ployz links and paths, and `/etc/default/ployz*`. It puts back each image tag the bake held, untags and removes every image the bake lacked, and empties the build cache. It restores the bake's own ployz install, its `/usr/bin/runc` (dropping any `runc.*` a wrapper left) and SSH key. It deletes what a run added under `/root`, `/srv` and `/var/tmp`, keeping systemd's private dirs and the Boat agent's `/var/tmp/ariana` and `/root/.kimi-code`. Last it drops the journal's archives, so the next claim logs only its own boot. `down` then compares a fingerprint of the guest with the one the day's first fresh clone of that bake, outside `--cloud` runs, recorded in `~/.cache/ployz/verify/boat/<bake>.<key>.fingerprint`, where the key hashes the fingerprint script and changes when the script does. Pruning a bake removes its fingerprints under every key. The fingerprint covers containers, image tags, build cache, volumes, networks, zpools, links, ployz paths and units, enabled units, listening ports, runc and the scratch dirs. A sandbox that matches is parked in `~/.cache/ployz/verify/boat/pool.ledger` with a fresh hour; any difference, or any reset, reboot or SSH error, deletes it as before and names what differed. The next `up` of the same bake claims parked sandboxes first, one per node, checks each against the fingerprint again and launches fresh ones only for the rest. It checks the start budget again for those after the claim, since a parked sandbox that fails its check needs a start too. Claim and park read which sandboxes live and which runs own them under the pool lock, and every change to a run's registry file takes `registry.lock` beside it. A warm three-Machine `up` from the pool takes about 40 seconds and no starts; each `down` takes about 30 seconds. `PLOYZ_VERIFY_BOAT_POOL` caps the parked sandboxes of all bakes together (6 by default); a full pool makes room by deleting the oldest sandboxes of bakes older in `bakes.ledger`, never the current bake's or a newer one's. A sandbox still being deleted holds its slot until Boat confirms the delete, so a full pool parks the new one only after that; a pool under the cap parks it at once. `0` turns reuse off. `ls` shows the pool per bake. `reap`, `up` and `down` delete parked sandboxes that are stopped or gone, or whose bake neither `bakes.ledger` nor any run keeps; `reap --force` empties the pool. A sandbox being deleted moves from `pool.ledger` to `retiring.ledger`, where no claim looks, and stays there until Boat confirms its delete, so a failed delete is retried next time instead of leaking. A key without `sandbox.delete-own` stops such a sandbox instead and drops it from the ledger once it stops; a failed stop leaves it retiring for the next try.

### A Machine stays joining

On Boat, before enrolling, `up` pings every pair of its Machines on their underlay address, and `add` pings the new one against the rest. A pair that doesn't answer fails the run as an infrastructure failure naming both Machines and their hosts, since WireGuard between them would never come up: the join would stay Joining, or Global catch-up and `server set` through one of them would time out. When it names a pair, or a later Machine's enrollment prints "The Server's daemon is running but still joining …" and then fails with "… stayed joining, so it never caught up with the Cluster from your other Servers …", and every retry fails the same way, `up` may be claiming the same parked pair each time. `up` claims the newest parked sandboxes first, and a failed `up`'s own teardown parks them again. Compare the `server add` targets in each failing run's `evidence/commands.jsonl`: each is `root@<node IPv4>:<port>`, so the same hosts and ports every run means the same pair. Add those IPv4s to `PLOYZ_VERIFY_BOAT_AVOID_NODES` and rerun: `up` then claims no parked sandbox on those nodes and puts the Machines elsewhere, from the pool or fresh. Keep it set on every `up` until the pair is gone: an `up` without it can claim the pair again once it needs more Machines than the pool holds newer parked sandboxes for. `PLOYZ_VERIFY_BOAT_POOL=0` rules the pool out altogether, at a start per Machine on every run that sets it. Left unclaimed, the pair stops at its hour, and the next `up` that uses the pool, a `down` that parks a sandbox, or `reap --yes` deletes it; any run that claims it renews the hour. Every checkout on this host shares the pool, so ask before you delete the pair sooner with `boat delete <id> --yes` on the ids of the `~/.cache/ployz/verify/boat/pool.ledger` entries whose `ssh` is one of those targets without `root@`, checking each is still there right before you delete it, since another run may claim it. Don't reach for `reap --force --yes`: besides the pool, it removes other sessions' live runs that are old or whose checkout or manifest is gone.

### Long runs and stopped sandboxes

- **Idle runs stop at the hour.** Only a `verify-cluster` command that takes the manifest renews the auto-stop. A run left alone, such as a `SERVERS=1` dashboard lab you drive only in the browser, stops at the hour even with `VERIFY_IDLE_TIMEOUT=0`. For a session longer than about 50 minutes, set each sandbox's lifetime up front: `boat extend <id> --hours <n>`, with the ids from `~/.cache/ployz/verify/boat/<run>.json`.
- **Replace a stopped run; resume none of it.** `boat resume` brings a sandbox back on a new host with a new address. `power on` then refuses it, and the mesh stays split until each peer's WireGuard endpoint is set by hand. `down` it and `up` a fresh run.
- **Recheck findings made after `power on` on Incus.** Boat and AWS `power on` start the volume plugin's socket before Docker; Incus boots the guest as it is and can start Docker first (#2240), so a Volume error right after it may be the lab. Reproduce it on a fresh `up` before filing.
- **One `up` holds at most 8 Machines** on Boat and Incus (`--machines` refuses more; AWS takes 256). That fits the per-minute start cap. When one fails readiness, `up` tears the whole run down; with the pool on, healthy sandboxes park rather than being deleted.
- **Save results as a long run goes.** A load generator that writes its report only at exit loses all of it when its sandbox stops. Write each interval to a file and fetch the files during the run.

### Lab topology

The lab's network differs from production in ways that can pass for product bugs. Label any address-family finding `lab topology?` until it reproduces on a dual-stack path.

- Boat Machines are public on IPv6 only, and a one-Machine run may have no public address at all; their IPv4 is private behind the node's NAT.
- This host and the lab Cloud are IPv4-only, and reach the Machines over SSH.
- Lab Machines never reach the production relay: each Boat start points `relay.ployz.dev` at loopback and refuses new https connections to the addresses it resolves to on this host. Replies to this host's own SSH still pass. Management goes direct, never relayed. A `--cloud` or `--cloud-attach` run is the exception: Cloud reaches a new Server only through the relay, so its Machines keep it open. Boat restores the bake's saved firewall rules, this block included, seconds after a fresh clone boots, so those Machines hold accept rules ahead of it: `iptables -S OUTPUT` lists both, and the accept rules win.
- No lab path exercises NAT64.
- A bare host reports the node's shared IPv4 until `server set --public-ip`; see [Bare hosts](#bare-hosts).

## Cloud pairing

```bash
run=$(scripts/verify-cluster up --daemon stable --cloud)
```

A fix proof on the product path runs `--cloud` and names its mode in the evidence. Without `--cloud` the cluster is Standalone, a test-only mode users don't run.

`--cloud` starts this checkout's dashboard (`../dashboard/scripts/verify/up.sh`) with Inngest and the worker. It then enrolls the Machines through it from the run's CLI, signed in as the seeded owner, rather than `--standalone`. `cli` then goes through Cloud as that device, and `doctor` also checks that Cloud lists exactly this run's Machines. `down` stops the dashboard it started. It skips the dashboard's idle stop, since a cluster's CLI calls are too brief to count as a connection. When the dashboard's `SERVERS=N up.sh` started the cluster instead, the dashboard owns it and its `down.sh` removes the cluster. Cloud enrollment needs a daemon that speaks this checkout's CLI protocol and reports its version. A release qualifies only when this checkout is that release's tagged commit; a release with the same version string can still predate the checkout's protocol. Any other release Machine enrolls on the checkout daemon, which `up` then compiles, and gets its release installed right after enrollment. It keeps the state the checkout made at enrollment, such as the Sealing Key and firewall rules, so it is not a genuine N-1 Server. For one, use `--bare` and enroll with the old release's install line or `server add --command`. Because it enrolled with this checkout's CLI, that run keeps this checkout's CLI. Any `--daemon` choice therefore works with `--cloud`, mixed ones included, and `doctor` also checks that Cloud reports each Machine's daemon version. Cloud enrollment pins the provider's `--public-ip` and `--wg-endpoint` as a direct join does (#3516). A release CLI before 0.3.8 drops them, so `up` also sets a Boat Machine's public IP with `server set` after it enrolls.

### Rule builds

```bash
run=$(scripts/verify-cluster up --cloud --rule-builds --machines 3)
```

`--rule-builds` needs `--daemon checkout` on every Machine. It runs real automatic deploy rule builds against the dashboard's fake GitHub, for checks of the grant pick, the runner's check-in, the push or the handoff. It needs Boat and `--cloud`. It starts the dashboard with `FAKE_GITHUB=1`, builds `ployzd` with `verify-faults`, and points each Machine's rule grants at the fake through a reverse SSH forward and `/etc/default/ployz-verify-github`, so the Servers check the fake's OIDC tokens and branch heads; `power on` and `add` set both up again. The fixture repository `acme/rules` holds the rule workflow, and its branches are real git commits. A dispatch of its workflow, or a push sent through the fake, which adds a commit, starts a run whose job is getployz/build's one step, `ployz build --cluster`, run with this run's CLI on this host's Docker. `up` writes the repository variable it needs, `PLOYZ_CLUSTER`, to `private/ployz-cluster` once the Servers enroll, and the build talks to the Servers with no Cloud in between. The job's exit completes the run and sends `workflow_run`. `../dashboard/.verify/run/fake-github.log` logs each run's start, with its log path, and its end.

```bash
scripts/verify-cluster cli "$run" -- project new rules
scripts/verify-cluster cli "$run" -- link --project rules
scripts/verify-cluster cli "$run" -- service add edge --repo acme/rules
scripts/verify-cluster cli --timeout 900 "$run" -- deploy --yes     # signs the rule; its build is a rule build
fake=$(sed -n 's/^PLOYZ_VERIFY_GITHUB_ORIGIN=//p' ../dashboard/.verify/run/env)
curl -X POST "$fake/_fake/webhook" -d '{"event":"push","installation":7,"repository":"acme/rules","ref":"refs/heads/main"}'
```

`project new`, `link` and `service add --repo` refuse for now ("isn't available yet"), so stage the Service in the dashboard until they return: write the manifest's path to `../dashboard/.verify/run/cluster`, run `passkey.sh add` and `trust`, connect, choose **Add from GitHub** with `acme/rules`, and **Deploy**. That signs the rule but starts no build: the card reads "May not be live" until the push above runs one.

- **Which Server took it.** The grant Server's journal says `admitted a rule build's grant … service=<name>`, and its `docker images` holds `ployz-build/<name>` at the pushed digest.
- **One Service per rule.** Every Service from `acme/rules` builds the same image. Two of them building at once on this one Docker can fail the second push with "the Build Grant does not allow this request", because Docker tries a cross-repository mount that a runner's fresh VM never would. Remove the extra Service rather than reading that as a product failure.
- **Built images stay.** Each job leaves its `ployz-build/<service>:pending` image on this host's Docker, so the Services in one lab should build distinct images.
- **Image tokens expire.** A rule build's image token lives 5 minutes, as GitHub's does, and a Server refuses it once it's expired. A deployment that starts later fails its create with "the GitHub token is outside its lifetime".

## Bare hosts

```bash
run=$(scripts/verify-cluster up --bare --machines 1 --daemon checkout)
run=$(scripts/verify-cluster up --bare --distro debian-12)
```

`--bare` boots fresh Boat hosts for installer work: plain sandboxes, not the bake, with this run's daemon binaries on `PATH` (`/usr/local/bin`, staged in `/opt/ployz-verify`) and nothing installed, enrolled or started. Boat keeps UFW on there, so `up` allows ports 80 and 443 through it; bare sandboxes are deleted at `down`, never pooled. A bare host you enroll yourself still reports the node's shared IPv4; run `ployz server set <server> --public-ip <address>` with the manifest's `address` before checking a domain. Before a release is published, the printed `server add --command` line and `server add ssh://` both 404 on GitHub. Install the staged binary first with `ployzd install --version <version> --storage zfs`, then join with `server add --no-install --storage none`. Only the published release proves the real install path; see soak's [Release phases](../soak/SKILL.md#release-phases). The plain base is Ubuntu 24.04 with Docker already running. Boat has no Debian base, so `--distro debian-12` boots the Debian 12 cloud image under KVM inside a default sandbox (4 vCPU, 8 GB) and reaches it through that sandbox; it adds under a minute to `up`. Debian 12's glibc is 2.36, older than a checkout build on this host links against, so a staged checkout `ployzd` won't run there. Build one for that glibc with `cargo zigbuild -p ployzd --target x86_64-unknown-linux-gnu.2.36`, outside kache, and push it to `/usr/local/bin` with `exec`. `exec`, `cli`, `update` and `down` work as on any run; `update` restages the binaries without installing them, and `doctor` does not apply. With `--cloud` or `--cloud-attach`, each host gets `PLOYZ_CLOUD_URL` in `/etc/environment` and no token, since it has not enrolled. The URL is this host's `http://localhost:<port>`, so `up` holds an SSH reverse forward of that port open for each Machine and checks that `curl` reaches the Cloud through it; `down` ends the forward.

A published install line keeps a `ployzd` already on `PATH` when its version string matches, and says `ployzd <version> retained`. So on a run whose staged checkout daemon reports the same version as the release, that line runs the checkout daemon, and the "N-1" Server is not one. For a genuine N-1 Server, stage the release itself with `--daemon <machine>=<version>`, or remove `/usr/local/bin/ployzd`, `/usr/local/bin/ployz-uninstall` and `/opt/ployz-verify` before the install line. `update` stages again, so remove them again after it. Then prove it: the `sha256sum` of `/proc/<ployzd pid>/exe` must equal that of the `ployzd` inside the release's daemon archive (`ployzd_linux_amd64.tar.gz` for the v0 and v0.4 lines, `ployzd_v1_linux_amd64.tar.gz` from v0.5 on, as `core/scripts/verify/releases.py` names them), once that tarball matches the release's `checksums.txt`. `checksums.txt` lists the tarballs, not the binaries.
