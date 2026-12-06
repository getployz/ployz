# Ployz Cloud

Ployz Cloud is the product and workflow context around creating, connecting, and operating Ployz runtime machines. It hosts each Organization's Config Store; authored-configuration terms (Working State, Saved State, Discard, Copy, Sync) live in the [core glossary](../core/CONTEXT.md). Shared runtime bootstrap terms follow that glossary too and are mirrored here for Cloud product language.

## Language

**Deployment Policy**:
Immediate Service preferences controlling automated admission and where its Image Builds start: automatic Git deployment, waiting for CI, watch paths, image update preference, and the Preferred Builder. Trigger evaluation combines current policy with Saved configuration and rechecks policy under the Environment lock before admission. Policy never enters configuration comparison or Discard. Waiting for CI counts check suites from other GitHub Apps, never Ployz's own. Waiting Git triggers resume after check-suite events or the ingestion sweep; all selected Services share one Environment admission.
_Avoid_: Staged source settings, runtime configuration

**Organization Cluster**:
The single runtime cluster owned by an organization. Adding machines expands the organization's cluster rather than selecting a separate cluster target.
_Avoid_: Project cluster, environment cluster, cluster draft

**Server**:
The user-facing name for a host participating in an Organization Cluster. Rust calls its runtime identity a machine; Cloud does not define a separate server truth.
_Avoid_: Machine in user-facing copy, Cloud server record

**Upgrade**:
Moving a Server's Ployz software to a newer published release, either automatically once the release has been out for 72 hours, for an Organization that turned automatic upgrades on, or when a user asks. An Upgrade whose result Cloud cannot observe reads as outcome unknown.
_Avoid_: Update (that is staging a change), self-update

**Rollout**:
One run of Upgrades over an Organization's Servers along its Release Channel: the Server a user named, or every online, idle Server behind, one at a time in name order. An Organization runs one Rollout at a time, and a Rollout stops at the first Upgrade that doesn't succeed.
_Avoid_: Fleet upgrade, batch upgrade, upgrade wave

**Halted release**:
A release whose latest Upgrade in the Organization didn't succeed, including one whose outcome is unknown. Automatic Rollouts skip it until a newer release is out or a manual Upgrade to it succeeds; manual Upgrades still run.
_Avoid_: Blocked release, paused rollout

**Volume**:
An Environment resource whose files survive deployments and restarts on the Server that hosts it. It is the Engine's Provisioned Volume by default, which product copy calls a Managed volume with a storage limit; a plain Docker volume is an explicit, not-recommended Advanced choice. Both stay local to that Server. Its storage is editable before deployment is requested, then fixed even if the attempt fails, except that a deployed Managed volume's storage limit changes by resize: grow from the dashboard or the CLI, shrink from the CLI. A Server without managed storage reads Docker only. A Managed volume does not imply backups. Its one copy elsewhere is a Mirror, refreshed every 15 minutes and when a user asks.
_Avoid_: Persistent storage as a resource name, network storage, replicated volume, Provisioned in product copy, ZFS in normal product copy except the Add Server opt-out

**Volume Run**:
One requested, bounded run over one Volume's copies: Mirror (make a read-only copy on another Server), Sync (refresh it), Delete Mirror, Move, Restore or Resize. Cloud runs it step by step, one at a time per Volume, and keeps its row as the user-facing record; each Server admits a step only against its own copy and lease record. A Mirror shows as `data-<server>`. Cloud also starts a Delete Mirror on its own for a mirror whose Volume no Environment still holds.
The `volume_run` row is the lock. Postgres admits one active row per Volume, each row takes a rising generation from one sequence, and a run claims its row by id, so a duplicate event exits at the claim. A per-Volume Inngest `singleton` must not guard it: it also skipped a taker's run while the yielding run still drained, so a `volume/run.taken` event cancels the run whose row was taken instead. Once a move's cut sends `Writer{start}` to the target, the commitment outlives its run: it stays owed until a release ends done, a restore takes an epoch or the target is removed, and moves, mirrors, syncs and seeds are refused meanwhile. A resize takes no epoch. A grow raises mirrors first and the writer last, then records the size; a shrink records first, then lowers the writer, then each mirror, and is refused while a Deployment of its Environment is in flight. The Store never records more than any copy holds.
A run carries a VolumeApproval: an approved Device signed it, or a person's passkey answered it in the browser, which drafts the workflow from the Servers' answers and shows the lines Rust renders from the signed body. Cloud only relays it, keeping it on the staged placement until its Deploy runs, or on the Approval of an agent's or the CLI's run, and each Server checks it. The run records which Servers took or refused each step under it.
_Avoid_: Replication, backup, job, sync job

**Server Policy**:
The roles (accepts builds, services, ingress) and labels of one Server, mirroring the runtime's Machine Role and Machine Label. Cloud requests a policy change as a queued operation and reads the resulting policy back from machine observation; it keeps no separate desired-policy record and policy is not part of any Environment's Saved State.
_Avoid_: Server settings draft, machine config, cluster-wide roles

**Founding Claim**:
The Organization-scoped assignment of one Server to found its Organization Cluster. It has no automatic expiry or transfer; the matching Server resumes it until completion or an operator performs a Manual Founding Reset.
_Avoid_: Token claim, founder election, leader election, founder failover

**Cloud Pairing**:
Cloud's Organization-scoped association with one Cluster generation, held on each Server as its `cloud` Management Client. The runtime knows only the Management Client, never the Organization or the Pairing Credential.
_Avoid_: Management Client, Cluster membership, live connection

**Connection Candidate**:
An Organization's protected access descriptor for one Server in its current Cloud Pairing. It permits a connection attempt but establishes neither membership nor live presence.
_Avoid_: Server catalog, online Server, registered member

**Management Capability**:
The protected bearer a Connection Candidate holds for reaching one Server over the in-process management transport. It grants shared administrative access; rotation revokes every previous holder, and removal is confirmed by a successful Clear response or an authenticated response explicitly confirming that the Server's `cloud` Management Client is cleared, never by absence or timeout.
_Avoid_: per-user permission, Pairing Credential, presence proof

**Management Identity**:
The Server's iroh public key that a Management Capability dials. It is not a mesh peer, a Machine ID, or evidence of presence.
_Avoid_: Machine ID, WireGuard key, online Server

**Manual Founding Reset**:
An operator-confirmed abandonment of a pending Founding Claim after endpoint access has been revoked. An absent Connection Candidate, failed connection, or timeout is not evidence permitting reset.
_Avoid_: Automatic reclaim, founder failover, token reset

**Forget Servers**:
An owner's or admin's explicit statement, in the dashboard or with `ployz server forget`, that the Organization's Servers were deleted, after which Cloud forgets its Cluster: the Config Store first cancels what might still run and lets go of Applied State, Namespaces and fixed Volume storage, then Cloud drops the Cloud Pairing (a stuck removal too), Connection Candidates, allocations, enrollment tokens and Server removals. Authored configuration, Deployment history, the Cluster Domain, and the Organization's Sealing public key and wrapped recovery backup stay; the next Server founds a new Cluster. The user's statement is the authority: Cloud tries every Server first and refuses while any answers or a fresh Founding Claim may still complete, so a failed connection only permits it, never triggers it, and Cloud never forgets on its own.
_Avoid_: Cluster reset, automatic cleanup, removing a dead Server

**Cloud Connection**:
Cloud's durable product-side relationship to an Organization Cluster after Cloud has confirmed access to the intended Server. A Cloud Connection exists only after reachability succeeds, and it is not cluster truth, machine membership, or recovery authority.
_Avoid_: Runtime authority, machine membership, Cloud control plane, recovery authority

**Accepted Machine Evidence**:
Durable machine-local material proving a host has held an accepted runtime machine identity or machine control-plane authority, such as accepted machine id state, NATS machine credentials, role authority material, or assigned substrate state. Failed or abandoned bootstrap attempt state, keeper binary presence, and generic install residue are not Accepted Machine Evidence.
_Avoid_: Install residue, failed attempt evidence, abandoned session evidence, Cloud-side redemption status

**Substrate Uninstall**:
An explicit local action that removes Ployz substrate and machine-local Ployz material from one machine. It may be forced despite Accepted Machine Evidence, but it does not remove cluster truth, delete user workloads, Docker images, Docker volumes, service containers, arbitrary networks, or runtime data by default. If no Accepted Machine Evidence and no removable Ployz substrate or material remain, it is an idempotent no-op success.
_Avoid_: Runtime wipe, machine removal, Cloud cleanup, destructive reset, force removed machine

**Self-hosted Cloud**:
A Cloud instance an operator runs on their own infrastructure from the released image: Cloud web, Cloud worker, Inngest, Redis and Postgres, with their own GitHub apps. It has no billing: Polar is never configured and every Organization runs unlimited. It sends no product analytics: PostHog is never configured. It still uses the Ployz-hosted relay, Hosted DNS, installer and release binaries.
_Avoid_: Standalone Cluster, on-prem control plane, self-hosted relay

**Billing Plan**:
The plan an Organization is on in Ployz Cloud: Free, or Production. Production is priced per production Cluster: $10 a month including two Servers, then $5 for each extra Server. An Organization has one Cluster today, so holding the Production Polar subscription is what makes it production. There is no plan column and no production flag on a Cluster. In Polar it is a fixed $10 price plus a graduated unit price, $0 for the first two units and $5 after, so one unit is one Server. Cloud keeps the subscription's units at the Server count, never below the one Polar requires: an increase is invoiced at once and a decrease applies at the next renewal. Production includes uptime and web analytics. One server-side check decides it from the cached billing row, never from Polar. An Organization without the subscription shows as Free and cannot see uptime or analytics. Every read of them answers a typed needs-Production state instead: the Monitoring tab, the Analytics page, `uptime_show` and `uptime_check`. Uptime emails are not sent. Collection never stops: checks run, incidents open and close, and analytics counts, so adding Production shows what was gathered. Nothing else is enforced. Display names are product copy, not stored values. A Self-hosted Cloud has no Billing Plan and includes uptime and analytics for every Organization, its `ANALYTICS_ENABLED` switch still applying.
_Avoid_: Free plan, Teams plan, Pro plan, Hobby, plan slug, subscription tier

**Member**:
A user who belongs to an Organization, with one role: owner, admin or member. Owners and admins invite, change roles and remove; only an owner can make or remove an owner. An Organization always keeps at least one owner. A member's commands act as them; when they leave or are removed, their Organization Tokens and Server Access end with the membership.
_Avoid_: Seat, collaborator, team member, user

**Invite**:
A single-use link an owner or admin makes to bring someone into an Organization with the role it names, admin or member. Whoever opens it signed in and clicks Join becomes a Member; the optional email is a label, not a check. It lasts 7 days and can be revoked; only its hash is stored.
_Avoid_: Invitation email, join code, share link

**Organization Token**:
A Cloud-owned bearer that acts as the member who made it in the one Organization it was made in, until it expires, is revoked, or the member leaves. Only its hash is stored. Cloud makes one only for a CI key or an Agent login: a CI key's is the token the key derives from its seed, of kind `cli`, held to reading, staging and deploying in the key's one Environment when it names one, and Cloud never sees its secret; an Agent login's Cloud makes and shows once. An Agent sandbox's, and one made before CI keys, is used as `PLOYZ_KEY`.
_Avoid_: API key, personal access token, CLI token, `PLOYZ_TOKEN`

**CI key**:
A CI key (see `core/CONTEXT.md`) whose one `PLOYZ_KEY` signs on Servers and, through the Organization Token it derives, acts in Cloud. `ployz key add --ci` registers that token's hash; `ployz key rm` revokes it.
_Avoid_: deploy token

**Agent login**:
An Organization Token of kind `agent` and an agent key on the same computer (see `core/CONTEXT.md`), made by `ployz login --agent`. Cloud hears the caller as an agent from the token's kind alone, never from a header the client sends, so an agent login's asks always wait for a person's passkey.
_Avoid_: MCP token, agent token (for the whole login)

**Install Line**:
The one command that adds a Server, pinned to this Cloud's release, naming the passkey or Device the Server trusts to found its Cluster or approve its join. `ployz server add --command` prints it with a single-use enrollment token and `--key pk1_…`. The dashboard's carries an Install Code instead. Every Server after the first joins only under its own approval, which Cloud relays and never signs. A line minted with Cloudflare Tunnel chosen founds the Cluster with every Door closed.
_Avoid_: Fleet Token, join token, bootstrap token, Waiting Server

**Install Code**:
The 24 characters the dashboard's Install Line passes to `join`: an 8-character token, then the first 80 bits of the SHA-256 of the `pk1_` key the Server will trust. The Server fetches the key from Cloud by that fingerprint and refuses one that doesn't hash to it, then trades the code for its own single-use enrollment token. It works for 1 to 100 Servers for 24 hours. The card makes one each time it opens and revokes the person's earlier codes that no Server used and no one copied. Twenty wrong codes against an Organization's fingerprint in an hour stop its codes working until the hour passes. Only its hash is stored.
_Avoid_: join code (that names a joining Server), enrollment code

**Passkey**:
A person's WebAuthn key, kept by Cloud as its public half under the person, not an Organization: one passkey serves every Organization they belong to. Cloud asks for one before any Organization opens, since it is how a person approves joins, Proposals, Deploy sheets and other signed changes from the browser. It signs; it encrypts nothing, and it counts on a Server only once that Server trusts it.
_Avoid_: Security key, org passkey, passkey request

**Setup**:
An Organization's one-time page that opens before its other pages: choose the Traffic Plan, then optionally add a Server and connect GitHub, then finish. Its steps reopen until it ends, and a finished Setup never gates the Organization again.
_Avoid_: Onboarding wizard, getting started, first run

**Traffic Plan**:
How an Organization wants visitors to reach its apps before its first Server exists: public ports 80 and 443, or Cloudflare Tunnel on a named zone. The first Install Line founds the Cluster with it; once a Server runs, the Cluster's own Doors decide and the plan is no longer read. The Cloudflare token is never part of it: it stays in the browser tab until the first Server joins.
_Avoid_: Ingress choice, door choice, web traffic setting

**Signed-in Device**:
A `ployz` CLI session a member approved in the browser. It acts in its own active Organization, which `ployz org use` moves among the member's Organizations and `ployz org new` moves into one it makes; the member's other sessions stay put. Logout or `ployz token rm` ends it at once.
_Avoid_: CLI login, device token

**Server Access**:
A Signed-in Device's or Organization Token's own `cli-<id>` Management Client on one Server, which Cloud sets on first live use. When the credential ends or its member leaves, Cloud refuses it at once and clears it on each Server; a Server that hasn't confirmed the Clear stays listed until a retry does.
_Avoid_: device key, CLI capability

**Cloud Lens**:
Cloud's role after bootstrap is to host the Organization's Config Store and to observe, display, and request operations against the Organization Cluster. Cloud is not the source of runtime truth and must not be the only authority needed to recover the cluster.
_Avoid_: Cloud control plane, cloud authority, hosted source of truth

**Organization rule**:
A permission rule an owner or admin sets for an Organization: allow, ask or deny, for one Config Store change (such as `deploy` or `remove`), in one Environment or all, for one kind of login (full, agent or ci) or all. `decide` weighs them after the built-in rules: deny beats ask beats allow, and an allow lifts only a built-in ask a person answers. An agent or a token never changes them. Every change shows in the Organization change log.
_Avoid_: policy row, permission override

**Organization change log**:
Cloud's record of which rows of an Organization's organization-owned tables changed, written by database triggers and read by transaction horizon (xid) cursor. Open tabs follow it through one change stream per Organization and re-read only the changed rows; runtime sessions follow it to notice a removed pairing. It keeps 24 hours; a cursor older than the oldest retained change reads in full. It names changes, not their content, and is never a source of truth.
_Avoid_: Event log, audit log, outbox, notification channel

**Cluster Domain**:
The base hostname under which an Organization's generated hostnames sit, owned by the Organization rather than by any Cloud Pairing, so it survives teardown and re-pairing. It has two sources. The Hosted source is the name the Organization holds from Hosted DNS: Cloud reserves it on the first deployment that needs a generated hostname, until then the Organization has none, and Hosted DNS picks the name and it never changes (no rename, no manual release; a name Hosted DNS reaps or retires is an operator incident, not a replacement). The Cloudflare source is a zone in the user's own Cloudflare account, chosen once in Settings, with generated hostnames one label below it; while it is the source, Cloud publishes no apex records, orders no certificate and holds no Cloudflare credential, since the user's API token is used for one setup and dropped. A custom hostname in the zone is covered by the zone's wildcard record; one elsewhere is judged by whether it reaches the tunnel, which Cloud checks by fetching a Machine id of the Cluster through it, since Cloudflare hides a proxied CNAME from DNS. A switch between sources moves every generated hostname and takes effect through a Deployment, which freezes the domain it expanded under; Cloud keeps the Hosted reservation and its lease through a Cloudflare period, so switching back finds the same name. A switch is a Doors change: the tunnel opens beside the public ports, the Environments redeploy under the new source, then the old Door closes. Cloud publishes the apex records for reachable ingress Servers, renews its lease hourly whether or not a Cluster is paired, keeps one wildcard certificate for the name and `*.name` (replaced within 30 days of expiry, its key stored encrypted in Cloud) published to the Cluster as Certificate Material, and releases it only when the Organization is deleted. The runtime never holds it; managed hostnames reach the runtime already expanded into explicit hostnames.
_Avoid_: Hosted DNS hostname as runtime state, generated domain as pairing state, observed cluster domain

**Cluster Name**:
The Engine's name for an Organization's Cluster, one DNS label that every Service's long private address carries (`<service>.<namespace>.<name>.ployz.internal`). Cloud keeps the name it wants and the name a Server last confirmed, since the Engine offers no read of it: a first Server founds the Cluster with the saved name or the Organization slug cut to 63 characters, and a rename waits, retried, until a Server is online to take it. A Server too old to take it refuses, and Settings shows why. Settings renames at once; `ployz cluster name <name>` asks y/N in the terminal, and an agent's rename becomes a Proposal.
_Avoid_: Cluster Domain, organization slug, hostname

**Deployment Page**:
The page for one Deployment: each Environment Node it changed, with its Node Outcome and Deployment Logs. While it is open, the canvas behind it lights up the nodes it changed; nodes since deleted or removed appear only on the page. The canvas never enters an attempt; it always draws the Environment as it is now.
_Avoid_: Deployment Mode, Editor Mode, deployment view of the canvas

**Target Node List**:
The Environment Nodes a Deployment covers, each marked changed, removed or needing a build against Applied State. It is provisional while the attempt is queued and freezes with the Attempt Target when the attempt starts.
_Avoid_: Attempt nodes, deployment diff, queued node preview

**Deployment Requirement**:
The caller-selected failure policy for updating one Service in an Attempt Target: required or opportunistic; manual Deploy makes every included Service update required. An opportunistic failure preserves or attempts to restore the prior working version and allows deployment work to continue only when that version is retained or recovery succeeds; a required failure or failed recovery cancels later phases.
_Avoid_: Healthcheck policy, application version constraint, optional service, independent deployment

**Opportunistic Update**:
An approved pending update to an opted-in Service included alongside another Service's Git-triggered deployment, where the triggering Service is required. An eligible pending revision is attempted once per new triggering deployment, even if an earlier attempt failed and recovered; pending updates do not start background retry loops.
_Avoid_: Optimistic UI update, background updater

**Copy**:
An Environment made from another in the same Project with **New environment** → **Copy from**; see the core glossary. Its Services, Volumes, Configs and plain variables arrive staged, not deployed, and the dialog's toast names the secrets that arrive Not set. Its Volumes start empty. Nothing closes it on its own and nothing ties it to its source; only Sync moves changes between them. **Empty** makes one with nothing in it.
_Avoid_: Branch, fork, clone, duplicate; "branch" alone for a Git branch (always "Git branch")

**Copied from**:
The Environment a Copy was made from, as it was called then, shown in Settings → Environment. A label only: it outlives that Environment, and Sync from picks it first while it is still there.
_Avoid_: Parent, branch of, upstream

**Sync**:
Bringing another Environment's changes into this one, done in the receiver: **Sync from** an Environment of the same Project lists each change the Store finds between the two, worded from → to and ticked. What stays ticked is staged in the receiver's Working State; nothing deploys and nothing moves on its own. Unticking a new Service leaves its settings out with it. A change that moved on either side since it was read stays out and shows as it is now; the rest land. A secret comes by name only: a value typed in the dialog is sealed for the receiver in the browser, else it arrives Not set. Sizing, domains, generated addresses, the Git branch, Volume data and Made-for-you passwords never sync. Nothing remembers a Sync afterwards: there is no Undo of one, no Never sync, and nothing follows another Environment's deploys on its own.
_Avoid_: Merge, promote, push, Follow, Never sync

**PR Environment**:
An Environment made for one pull request when a member deploys it under its repository's preview rule: a copy of the PR plan's start-from Environment with empty data, its Services running the pull request's commit with one replica each. It closes when the pull request closes. Nothing it changed lands anywhere when the pull request merges; a Sync from it into any Environment stages now.
_Avoid_: Preview, preview deployment, review app. Exception: the public site calls it a preview environment, the phrase its readers use.

**Not set**:
A secret with no value in this Environment. Nothing blocks on it: deploys skip it and say so, and it is highlighted where it lives.
_Avoid_: Needs a value, missing secret, blocked

**Off**:
An Environment shut down with its settings kept: its services and their data are gone from the servers, while its Working and Saved State and its pull request stay. Deploy, or the next push admitted for it, deploys the same Environment again: its Volumes start empty. It is Off once its shutdown has removed them; a shutdown that fails leaves it on, and Shut down runs again. Only PR Environments shut down, from the Sync button's menu at any time; one whose pull request closes is removed as a running one is.
_Avoid_: Paused, stopped, sleeping, scaled to zero

**Cloud Deployment Stage**:
The current progress of a Deployment. Durable statuses are queued, planning, and deploying before a terminal outcome. Image Builds start when the attempt is dispatched and are progress within any non-terminal status; they never hold the Environment execution slot. Image delivery is progress within deploying; that status owns the Environment execution slot until cleanup completes or the outcome is recorded as unknown. Image Cleanup runs after the terminal outcome releases the slot and never changes the status. It is distinct from a runtime Phase, which groups dependency-ordered services inside a Deploy Plan.
_Avoid_: Phase, prepared, build status

**Pending Attempt**:
A queued Deployment admitted while another queued attempt is already building (it has a run). An Environment has at most one building and one pending attempt, besides the attempt holding the execution slot. The newest admission, manual or automatic, always replaces the pending attempt, including a Retry or one carrying a reviewed volume removal; the replacement's Saved revision still carries that review, so the removal still happens. The building attempt is never replaced. The pending attempt is dispatched, and its Image Builds start, only when the building attempt leaves queued: it takes the slot, fails, or is cancelled.
_Avoid_: Waiting attempt, second queue, backlog

**Deploy Preview**:
The read-only Core projection Cloud persists after preparation and image delivery, before confirming application execution. It is product history rather than runtime authority; the live prepared handle owns confirmation and retained image resources.
_Avoid_: Deploy Plan, reservation, dry run

**Build Receipt**:
Private evidence retained from a completed Image Build so deployment in the same or a later Deployment can reuse matching build output. Core rechecks content availability and required platforms; receipt retention does not advance Applied State.
_Avoid_: Applied image, deployment success

**Build Platform Requirement**:
The set of target platforms a service image must cover for one Deployment, derived by shared Core preparation from placement and build settings. Preparation checks actual destinations again before image delivery. A reused image receipt may cover a superset.
_Avoid_: Organization Cluster architecture, global build platform, builder architecture

**Cloud Collector**:
The OpenTelemetry Collector inside Cloud that takes a Machine's logs, metrics and traces after Cloud's web service has verified the Machine's token. It stamps every record with the Organization that verification found, whatever labels the sender put on it, and writes to Cloud's ClickHouse. The `OrgId` column is the only tenancy: attribute maps hold what the sender put, except the stamped keys on a record's resource, scope and own attributes, so a reader filters on `OrgId` and never on an attribute. It answers a Machine only once the batch is on its own disk, and keeps it there until ClickHouse has written it; when that queue is full it answers with a refusal and the Machine retries. No Machine reaches it directly, and without it Cloud keeps no observe data.
_Avoid_: ingest gateway, telemetry proxy

**Machine token**:
The bearer a Machine signs with its management key to post to Cloud's OTLP routes, valid for at most a day. Cloud takes the Organization from the Machine's row, never from the token or the batch.
_Avoid_: API key, OTLP key

**Deployment Logs**:
The user-facing output for a Deployment: its lifecycle events together with output from the Service Containers and Hook Containers created by that attempt. Container output comes from each Server's Log Store, so it outlives the containers until it ages out; a Server that doesn't answer is named rather than silently left out. Availability of container output is distinct from retention of the attempt’s lifecycle history.
_Avoid_: Deploy Progress alone, Build Logs

**Image Build**:
The build of one Service image within a Deployment, with its own Build Steps, output, and outcome. An attempt's Image Builds may run on different Builders at the same time; when one fails, the others still finish and leave Build Receipts before the attempt fails.
_Avoid_: Build batch, combined build log, Bake run

**Builder**:
A place that runs Image Builds: the Organization Cluster, which chooses one of its Servers, or GitHub Actions in the Service's own repository. The Cluster picks the Server named in the Service's latest Build Receipt while it accepts Builds and is reachable (its build cache is warm), otherwise it spreads the attempt's builds across Servers that accept Builds; each Image Build records the Server and why it was chosen.
_Avoid_: Build host, build runner, builder Server; Builder for Dockerfile or Railpack

**Build Order**:
The Organization's ordered list of Builders that an Image Build tries, moving to the next only when the current one does not start the build in time. The last Builder in the order waits instead. A Service's Preferred Builder is tried before it. A build that has started moves on only when GitHub fails it for infrastructure reasons (the runner stopped before its final report, the run pushed nothing without a failed Build Step, the runner couldn't install ployz, or the run ran out of time); a failed Build Step is final, and the last Builder has nowhere to move, so the build fails with that reason. Until the Organization chooses one, its Build Order is its servers only, then GitHub first once any repository its Services build from has the Build Workflow.
_Avoid_: Build pool, build preference, fallback builder

**Preferred Builder**:
One Builder a Service tries first, before the Organization's Build Order: GitHub Actions or one specific Server. When it does not start the build in time, the Image Build continues with the Build Order; it never forbids the others. A preferred Server that is gone or no longer accepts Builds when the build starts sends the Image Build back to Auto (the Build Order alone), and the Image Build records why.
_Avoid_: Builder override, pinned builder, build target

**Build Workflow**:
The `.github/workflows/ployz-build.yml` file that lets GitHub Actions be a Builder for one repository. It only runs when Cloud dispatches it, and calls the `getployz/build` Action. A repository is ready when the workflow is active on its default branch; Cloud checks this from GitHub and never writes the file itself.
_Avoid_: CI pipeline, build config, GitHub integration

**Build Step**:
One unit of an Image Build: a BuildKit step (a Dockerfile instruction, image resolution, or context transfer) or a Ployz-owned phase such as source upload, waiting for a runner, installing ployz, pushing, or sending the image to a Machine. Each is recorded where it happens, so its timing is honest: Cloud times the wait for a runner, the runner its install and push, the Engine the rest. A Build Step is keyed stably within one Builder's go at its Image Build, changes state until it completes, and owns the output attributed to it. Each go is a section of the Image Build's one log; a later one opens with why the build moved there. Build Steps are retained with the attempt, separately from lifecycle history.
_Avoid_: Build log line, vertex, build stage (a Cloud Deployment Stage is not a Build Step)

**Database Preset**:
A built-in shortcut that creates an ordinary image Service, its Volume, and its variables for a common database (PostgreSQL, Redis, MongoDB, MySQL), mirroring Railway's templates. Its password is a Generated Value, so each Environment's copy makes its own. Nothing records the preset afterwards; the result is edited, deployed, and removed like any other Service.
_Avoid_: Database (as a resource kind), template, add-on

**Agent sidebar**:
The dashboard's chat with an agent that acts in the Organization through the same commands `ployz mcp` offers, as the signed-in member: the compiled agent tools plus Cloud's published commands marked `agents: true`. A command marked `agents: false` never reaches an agent, in the sidebar, in `ployz mcp` or at `/mcp`. Its threads are kept per member and Organization. Every call it makes that destroys something, and every Deploy, restart or stop it asks for, becomes a Proposal a person approves, while a person's own buttons and CLI never make one.
_Avoid_: Assistant, copilot, AI panel

**Private Access**:
Reaching an Organization's Cluster from the team's own tailnet, through a Tailscale router on every Server (the Engine's Private Access). Organization, Integrations turns it on with a Tailscale auth key pasted in a form; Cloud hands the key to the Servers, which seal it to the Cluster, and keeps neither the key nor its sealed form. The section reads which Servers run a router from the Servers themselves, so a Server added later shows its router with no further step. `ployz cluster private-access` and agents can't turn it on or off; they point to Integrations. What the Servers do with the key is shown per Server in Integrations: after a refused key the person tries another key or turns Private Access off there. Turning it off asks for a confirm, since each router forgets its identity and the routes need approving again.
_Avoid_: VPN, Tailscale integration, tailnet Service

**Proposal**:
An ordered plan an agent asked for that needs a person, which the agent stages step by step, presents, and a person approves at once with one passkey prompt. A step is a Service restart, stop or start, one Deploy, or one call held exactly as the agent made it: a Cloud operation, a published command or a Config Store write, bound to the digest of what it would do, so it runs only while its plan still has that digest and is refused when the plan moved. Agents never act destructively without one; people never make one, since their own dashboard dialog or terminal confirms what they do. The prompt answers one statement, the Proposal's ID and the digest of each step as the card showed it, in order, and Cloud checks the answer before it marks the Proposal approved or runs any step: it must come from a passkey the approver added in the Organization that one of its Servers trusts (any they added, while there is no Server), over the steps as they stand. A missing or mismatched answer approves nothing, so a session or an agent's token can't approve its own ask; denying takes no prompt. No Machine checks this statement, so a breached Cloud can still restart, stop or start through its management connection. Cloud runs the steps in order, each after the one before it ends done, and a step that fails leaves the rest unrun. A Deploy from an agent, or one that leaves Services unsigned from a caller with no key, becomes a Proposal holding the whole Deploy as asked, bound to the review it was asked at, with one link to `/cloud/<org>/approve/<id>`. There a person who can deploy plans it again with their own passkeys, makes any Pending value, and one tap signs it and approves it, with the automatic deploy rule as a Source step when a Service builds from GitHub and no kept rule approves it; the bundle's operation ID is drawn from the Proposal's statement, so Cloud checks that same answer, and a Deploy with nothing for Servers to check answers the statement itself. A plan that moved since denies it. The approved Deploy carries that rule, which the Store keeps as the Environment's rule when it admits the Deploy, only if the kept rule and review are still the ones signed. Cloud then admits it as the asker, while the asker and the credential that asked still hold it, and its progress is that Deployment's. In a Protected Environment, only someone who can protect it approves one, and a member who can't protect it can't make the change themselves.
_Avoid_: Approval, approval request, batch, plan (as a noun for this), multi-approval, workflow

**Deploy sheet**:
What a person's Deploy from the dashboard shows when the Store's plan names Services with no signed version: the lines the person's passkey signs for each, with the whole image reference. The browser drafts one version of each as one passkey bundle with the ployz-core code the Servers run, and one prompt signs them all; the Deploy carries them as its versions, at the review the person read. Cloud only relays the plan, the digest it looked up for each tag and the answer, and each Server checks every step. A plan that moved, a Service only a rule or a digest can cover, a Server too old to check it, or a passkey no Server trusts stops the Deploy before the prompt. A Deploy that moves past the plan before it is admitted is refused and the sheet shows the plan as it is now; an answer never moves to another plan.
_Avoid_: Proposal (that is an agent's ask), confirm dialog

**Run card**:
The Agent sidebar's view of the Deployment a command started, in the Deployments place's words and statuses.
_Avoid_: Job card, task card

**Call report**:
Cloud's record of one Agent call (see the core glossary for what counts as one and when a Reason is required), made as the member and Organization whose credential made it. Cloud `/mcp` and the Agent sidebar record in process, and refuse a call without an `intent` the same way `ployz mcp` does. `ployz mcp` and the CLI post theirs to `/api/cli/agent/calls`, best effort, so a slow or missing Cloud never changes a result. It holds the tool or command name, the Reason, how long the call took, and the kind of failure. Arguments and results are never part of it. Signed out, a run reports nothing, because it has no credential to report as.
_Avoid_: Audit log, usage event

Git repository identity and access are separate. Cloud can read a public GitHub repository anonymously or use an Organization member's connected GitHub App installation. Public access never falls back to installation credentials. Both paths pin a commit per Deployment and materialize it through the same source acquisition module. Automatic Git deployment and CI gating require installation access; public sources deploy manually.

Cloud infers deployment ordering from bound Service variable references in the frozen Attempt Target. A Config's references count as references of every Service that mounts it. Dependencies complete normal startup monitoring before dependent hooks and containers; explicitly configured HTTP health checks also gate unchanged dependencies. Edges within reference cycles are ignored, while dependencies entering or leaving those cycles remain. Literal text, self references, and references to empty Services do not impose ordering.
