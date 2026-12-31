---
name: verify-dashboard
description: Run a seeded, signed-in Ployz Cloud dashboard for this checkout and prove a UI change works in a real browser. Use after changing dashboard/ UI, routes or loaders, when asked to verify, screenshot or click through Ployz Cloud, or when a fresh worktree needs the dashboard running.
covers:
  - core/scripts/artifacts.py
  - core/scripts/build-cloud-sdk.sh
  - core/scripts/cloud-sdk-stale.sh
  - dashboard/scripts/verify/
  - dashboard/src/components/shell/DashboardAccountMenu.tsx
  - dashboard/src/components/shell/create-environment-dialog.tsx
  - dashboard/src/components/shell/dashboard-navigation-model.ts
  - dashboard/src/components/shell/environment-breadcrumbs.tsx
  - core/crates/ployz-sdk/templates.json
  - dashboard/src/modules/live-cluster/live-cluster.server.ts: environmentStaging, handOffDeploy
  - dashboard/src/modules/live-cluster/places.ts
  - dashboard/src/modules/live-cluster/use-deploy.ts: useDeploy
  - dashboard/src/modules/live-cluster/ui/add-from-github.tsx
  - dashboard/src/modules/live-cluster/ui/add-service.tsx
  - dashboard/src/modules/live-cluster/ui/add-template.tsx
  - dashboard/src/modules/live-cluster/ui/config-files-section.tsx
  - dashboard/src/modules/live-cluster/ui/connect-gate.tsx
  - dashboard/src/modules/live-cluster/ui/deploy-bar.tsx
  - dashboard/src/modules/live-cluster/ui/deploy-details.tsx
  - dashboard/src/modules/live-cluster/ui/deploy-on-push.tsx
  - dashboard/src/modules/live-cluster/ui/domains-section.tsx
  - dashboard/src/modules/live-cluster/ui/environment-canvas.tsx
  - dashboard/src/modules/live-cluster/ui/history-page.tsx
  - dashboard/src/modules/live-cluster/ui/live-environment.tsx
  - dashboard/src/modules/live-cluster/ui/private-addresses.tsx
  - dashboard/src/modules/live-cluster/ui/service-access.tsx
  - dashboard/src/modules/live-cluster/ui/service-controls.tsx
  - dashboard/src/modules/live-cluster/ui/service-inspector.tsx
  - dashboard/src/modules/live-cluster/ui/service-settings.tsx
  - dashboard/src/modules/live-cluster/ui/volume-inspector.tsx
  - dashboard/src/modules/machines/add-server/pending-joins.verify-fixture.ts: verifyPendingJoins
  - dashboard/src/modules/metrics/metrics.verify-fixture.ts: verifyServiceData, verifyServerData
  - dashboard/src/modules/runtime/runtime-rows.verify-fixture.ts: verifyRuntimeRows, verifyKinRuntimeRows, verifyRuntimeMachineRows
  - dashboard/src/modules/volumes/volumes.verify-fixture.ts
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/account-sections.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/agents-settings.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/backups-settings.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/forget-servers-dialog.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/github-settings.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/integrations.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/members-settings.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/organization-danger.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/organization-name-section.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/passkeys-section.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/registry-logins-settings.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/tokens-settings.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/-components/trash-settings.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/billing.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/drafts.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/index.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/integrations.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/security.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/account.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/servers/-components/sealing-alerts.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/servers/-components/servers-unreachable.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/servers/index.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/servers/private-networking.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/settings.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorOverlay.tsx
  - dashboard/src/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/
  - dashboard/src/server/config.server.ts: verifyAddFromGithub, verifyGithubOrigin, verifyMetrics, verifyPostshibaOrigin, verifyRuntime
removed:
  - dashboard/src/modules/volumes/volumes.server.ts
  - dashboard/src/modules/config-store/config-store.server.ts
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify the dashboard

One command gives this checkout its own Postgres, seed and `vite dev`, signed in as Ada Lovelace. `scripts/verify/as.sh grace` or `linus` switches the browser to a colleague with a lesser role. Checkouts run side by side. Drive it with `agent-browser`. Run commands from `dashboard/`.

## Launch

Pick the mode from what the change shows. UI that reads a running Server (runtime status, Logs, metrics, Monitoring, deploy progress, upgrades, Volume copies) needs `SERVERS=1`; one Server is enough unless the screen compares Servers. Without it those screens stay empty, so sample data on a page is not proof. Plain `up.sh` covers everything that reads only Postgres.

```bash
scripts/verify/up.sh          # free port; BILLING=1 scripts/verify/up.sh turns billing on
scripts/verify/up.sh --fresh  # restart vite and Postgres instead of reseeding in place
SERVERS=2 scripts/verify/up.sh   # also real Servers paired through Cloud; DAEMON=stable (default), beta, checkout or a version
FAKE_SERVERS=1 scripts/verify/up.sh   # no real Servers; the Servers list shows fra-1, fra-2, syd-1 and ams-1 (Degraded) from a fixture
FAKE_GITHUB=1 scripts/verify/up.sh    # Cloud talks to a fake GitHub; connecting a repository works end to end
MAIL=1 scripts/verify/up.sh           # Cloud sends mail into a local Mailpit inbox; nothing leaves the machine
```

With `SERVERS`, `up.sh` also starts an Inngest dev server and the worker for this checkout, then runs `../core/scripts/verify-cluster` (see [verify-server](../verify-server/SKILL.md)). That command enrolls the Machines through this dashboard from a CLI signed in as Ada. Deploys and enrollment follow-ups then really run. `.verify/run/info` adds the Inngest UI URL for function runs and the `verify-cluster cli` line for the cluster. `DAEMON` is a space-separated list of `[machine-N=]SOURCE` choices passed to `verify-cluster up --daemon`, so `DAEMON="checkout machine-2=0.2.3"` runs machine-1 on this checkout and machine-2 on the 0.2.3 release. Every choice enrolls. A release Machine that cannot enroll with this checkout's CLI enrolls on the checkout daemon first and then gets its release, so `stable` off a release commit compiles the daemon. The Machines are Boat sandboxes by default; the first run of a new recipe bakes their snapshot, which takes a few minutes. `stable` and `beta` resolve on the checkout's release line (`ployz.sh/v0.5/stable` for 0.5.x); until that line has a release, they fail, so pass `DAEMON=checkout`.

A fresh worktree is fine: `up.sh` installs `node_modules` and builds the native SDK when either is missing or stale. The SDK build is shared across worktrees through `~/.cache/ployz/artifacts`, keyed by the Rust sources (edits included), so only the first checkout of given sources compiles it (about 2 minutes). Without `SERVERS` the default is `SDK=stale`: when the SDK interface is unchanged, up.sh takes main's build and `sdk.log` says `stale main@…`. After a Rust change the UI must see, run `SDK=exact scripts/verify/up.sh`; `SERVERS` always builds exact. A warm run takes about 40 seconds on a busy host. Rerunning it in the same mode reseeds in place, except with `SERVERS`, `FAKE_GITHUB` or `MAIL` (anything that runs Inngest), or a pending SDK rebuild, which always restart: it empties the tables and seeds again while vite keeps running. Every cookie keeps its value, but an open page that asks for its session while the tables are empty, as an Environment page does, gets the cookie deleted, and its next load lands on `/auth`. Run the `cookies set` line again (or `as.sh`) to sign the browser back in. `--fresh`, a different mode (`BILLING`, `FAKE_SERVERS`, `FAKE_GITHUB`, `MAIL`, `SERVERS`), a different port, new dependencies, an SDK rebuild, an edited `up.sh` or a dead Hosted DNS restart vite and Postgres. It prints the URLs, the two `agent-browser` lines to run and an `as.sh` line, and saves them to `.verify/run/info`. It never prints a secret: the cookie sits in `.verify/run/cookie` (mode 600, as are `seed.json` and `env`, in a mode-700 `.verify/run`), and the `cookies set` line reads it with `$(cat …)`. `.verify/run/cookie-name` holds the cookie's name, which `BILLING=1` changes to `__Secure-better-auth.session_token`.

The seed (`scripts/verify/seed.ts`) writes people, sessions and a fake Server straight into Postgres. Cloud holds no Projects, so it seeds none:

| Where | What |
| --- | --- |
| organization `ada` | Ada Lovelace (ada@example.com) owns it, Grace Hopper (grace@example.com) is an admin and Linus Torvalds (linus@example.com) a member. Grace and Linus also own personal organizations `grace` and `linus`, as every sign-up does, but their sessions act in `ada`. `seed.json` holds each one's session cookie (`cookie`, `graceCookie`, `linusCookie`) |
| organization `ada`, Servers | without `SERVERS`, one fake Server paired with a throwaway Sealing Key no Server holds; `FAKE_SERVERS=1` adds the fixture fleet below |
| staging inbox (without `SERVERS`) | `shop--production` holds a staged image change on `web` (nginx:1.28-alpine → nginx:1.29-alpine) and an agent's proposal "Turn on debug logs" under **Drafts → Proposals**. No Server answers the fake one, so the canvas can't land them |
| metrics (`src/modules/metrics/metrics.verify-fixture.ts`, without `SERVERS`) | ClickHouse-shaped rows that go through the same history code as a real read. Services: web normal on Servers `0123…` and `1111…`; api and worker normal on `0123…`; postgres normal on `0123…` with a gap in the middle third, an OOM then a non-zero exit, and disk reads and writes; any other Service no readings. Servers: `0123456789abcdef0123456789abcdef` normal with CPU, memory, eth0 (lo and docker0 hidden) and every disk part (total, free, volumes, mirror slots, logs and metrics, other), with a short gap mid-range; `4444…` reporting with no readings; any other id not reporting |

With `SERVERS`, the seed skips the fake Server and leaves pairing to the real Servers that enroll. To seed different state, add writes to `seed.ts`. It is typechecked with the app, so a refactor that breaks it fails `pnpm typecheck`.

## Doctor

```bash
scripts/verify/doctor.sh      # read-only; one line per check, exit 1 on any FAIL
```

It checks `node_modules`, the SDK, that the instance started, the container, vite, the fake Hosted DNS and a signed-in `/cloud` redirect. With Inngest running (`SERVERS`, `FAKE_GITHUB` or `MAIL`) it also checks Inngest and the worker, and with `SERVERS` `verify-cluster doctor`. A FAIL names its fix. Read `.verify/run/vite.log` for server errors.

## Drive

```bash
S=$(cat .verify/run/session)
# paste the two agent-browser lines from .verify/run/info (cookies set, then open), then:
agent-browser --session $S snapshot -i -c        # accessible names + refs
agent-browser --session $S click @e14
agent-browser --session $S screenshot "$PWD/.verify/evidence/<name>.png"
```

- `snapshot -c` drops plain text that sits outside an interactive element, such as an empty state's title ("No matching projects"). Use a plain `snapshot` to read text.
- Find controls by accessible name in `snapshot -i`, then `click @eN`. Refs change after each navigation, so snapshot again. `find role <role> --name` misses some controls (the canvas **Find** button is one); refs always work. The handles for each area are in [features/](features/README.md).
- If a click reports that an element is "covered by" another, a sheet or dialog is open. Close it first, with `press Escape` or its **Close** button.
- The devtools button is invisible until hovered but covers the bottom right corner, such as **Deploy** in Details. When a click reports a button there as covered by an `<img>`, `focus` its ref and `press Enter`.
- Pass `screenshot` an **absolute** path. A relative path lands in agent-browser's temp dir.
- Single-quote URLs that contain `~` or `$` (`'/cloud/ada/~/servers'`).
- Inspector textboxes save on Enter or when focus leaves them (`press Tab`). A name, a new file name or a registry token waits for its ✓ (or Enter). A `fill` with focus still in the field is not saved yet.
- After any write, `reload` and snapshot again. That proves the write persisted rather than living only in optimistic UI.
- Bring a tab to front (`tab tN`) before reading what polls there. A background tab is `hidden`, TanStack Query skips its interval refetches, and its snapshot reads stale; the switch rereads at once, so a stale reading after it is a real bug.
- If a page never becomes interactive (a bar, sheet or button missing), read `.verify/run/vite.log` before you call it a UI bug. `Failed to fetch dynamically imported module` on a cold start's first page means vite was still bundling: reload once and check again. `dependencies optimized: …` then `reloading` mid-session means a dependency was found late: add it to `optimizeDeps.include` in `dashboard/vite.config.ts`. With neither line in the log, run `agent-browser --session $S network requests`: scripts still listed without a status mean vite never answered them, so load the page again. Otherwise treat it as a real client error.
- To see a page as another role, run `scripts/verify/as.sh ada|grace|linus`. It sets that person's cookie in the session and opens Ada's Projects page, `/cloud/ada/~`. Their cookies keep their values across reseeds, so after one, rerun `as.sh`, or Ada's `up.sh` lines, to sign the browser back in. For the CLI, `export PLOYZ_CONFIG=$(scripts/verify/cli-as.sh grace)` (or `linus`, `ada`) signs a `ployz` in as that person and approves it with their cookie. A reseed signs it out, so rerun it after one.
- Grace and Linus each belong to two organizations, their personal one and `ada`. A visit to their personal one makes it the session's active organization, and `/cloud` then lands there. Rerun `as.sh`, or pick "Ada Lovelace's Projects" in the switcher, before you trust what the page shows.
- grace@example.com and linus@example.com are already members of `ada`. To test inviting someone new, use another address.
- Passkey-signed flows (a Deploy from the dashboard, Remove mirror, Restore, Roll back) need a passkey the browser can sign with and the Servers trust. The seeded passkey has no private key in the browser. With `SERVERS=N`, after setting the cookie, run `scripts/verify/passkey.sh add`. It starts a WebAuthn virtual authenticator on the session's tab and adds a passkey on the Security page. Then run `scripts/verify/passkey.sh trust`, which approves that passkey from the run's CLI device on every Server, as `ployz device approve <code>` does for a person. Prompts then answer at once. `add` checks that the authenticator holds the new passkey and restarts it if not (a passkey sometimes lands elsewhere, and signing then fails with "Your passkey didn't answer"). If three tries fail, run `agent-browser --session <session> close`, set the cookie again and rerun `add`. The authenticator lives on that one tab, so drive the run in it. `down.sh` stops it. To test a refusal, run the flow between `add` and `trust`.

## Fault injection

To see how a screen handles a slow, failing or dropped write, wrap `fetch` in the page. Server functions post to `/_serverFn/`. Paste this with `agent-browser eval` or `preview_evaluate`:

```js
window.__fault = { mode: "delay", ms: 1500 }; // "delay", "error", "drop", or null for none
window.__log ??= [];
window.__fetch ??= window.fetch;
window.fetch = async (input, init) => {
  const url = typeof input === "string" ? input : input.url;
  const method = (init?.method ?? (input instanceof Request ? input.method : "GET")).toUpperCase();
  const fault = window.__fault;
  if (fault && method === "POST" && url.includes("/_serverFn/")) {
    window.__log.push({ url, mode: fault.mode, at: Date.now() });
    if (fault.mode === "delay") await new Promise((done) => setTimeout(done, fault.ms));
    if (fault.mode === "error") return new Response("injected", { status: 500 });
    if (fault.mode === "drop") throw new TypeError("Failed to fetch");
  }
  return window.__fetch(input, init);
};
```

`window.__log` counts the posts the page sent, so you can check whether a Retry posts again. A full page load drops the wrapper: reload, a typed URL, and back or forward. Paste it again after each, and check that `window.fetch !== window.__fetch` before you trust a result.

## Evidence

Save evidence to `dashboard/.verify/evidence/`, which is gitignored and survives `down.sh`. A verification counts as proof only when it:

1. drives the real user path (clicks and typing, not a URL or a database write standing in for them),
2. captures both the action and the resulting state (a screenshot or snapshot before and after),
3. shows that the effect persisted (reload; or query the database with `docker exec <session> psql -U postgres -d ployz_cloud`),
4. reports every check that could not run, along with the reason.

## Cleanup

```bash
scripts/verify/down.sh        # stops every process up.sh started and the cluster; removes the containers, browser sessions and .verify/run; keeps .verify/evidence and .verify/github.json (KEEP_BROWSER=1 keeps the sessions)
```

The instance runs `down.sh` by itself after 15 minutes with nothing connected to vite; an open page counts as connected. `VERIFY_IDLE_TIMEOUT=<seconds>` changes that, and `0` keeps it up.
Every `up.sh` first runs `scripts/verify/reap.sh`, which removes verify containers another checkout left behind: ones whose checkout is gone, or whose vite has stopped. It leaves any container younger than 10 minutes, since its `up.sh` may still be starting. It keeps an instance whose vite still runs and names one whose idle watchdog died; that checkout's own `up.sh` starts a watchdog again. It leaves a checkout this host cannot fully see, such as an unmounted or private directory. `VERIFY_REAP_DRY=1 scripts/verify/reap.sh` lists what it would remove.

Restart an instance only through the scripts: `up.sh --fresh`, or `down.sh` then `up.sh`. Both reseed; no mode restarts a dead instance's processes and keeps its data. `reap.sh` reads the pid `up.sh` records in `.verify/run/vite.pid` and, when that is stale, whatever listens on the checkout's port. A vite started by hand on another port reads as dead, and another checkout's `up.sh` then reaps the live Cloud and deletes its database.

## Known gaps

- Without `SERVERS`, no Server answers. Logs and runtime status stay empty. Without `SERVERS`, `FAKE_GITHUB` or `MAIL`, Inngest points at a dead port, so anything that sends an Inngest event fails at that call.
- Without `SERVERS`, metrics are fixture rows (`PLOYZ_VERIFY_METRICS=1`), not readings; they prove the charts and states render, not that a Machine's worker sends them to ClickHouse.
- `FAKE_SERVERS=1` (`PLOYZ_VERIFY_RUNTIME=1`) fakes the Runtime Watch with four Servers: fra-1 (`0123…`) answers metrics, fra-2 (`1111…`) is offline and doesn't answer, syd-1 (`2222…`) runs 0.2.4 and needs an upgrade, ams-1 (`4444…`) answers with no readings yet. fra-1 also reports a host posture (2 GB memory, no swap, reboot required, public listeners). The same switch feeds the Volume fixture (mirrors and snapshots; pick a scenario by writing healthy, copying, lagging, silent, not-ready, unprotected, full, home-down, handed-down or not-in-use to `.verify/run/volumes-scenario`) and three pending joins: the Servers page lists s012 and s013 under **Waiting for approval**. Only what reads these fixtures sees them; deploys still go nowhere. `FAKE_SERVERS=kin` instead seeds a `kin` project with an applied Deploy "Ship kin" and a matching runtime fixture.
- Hosted DNS is fake (`scripts/verify/hosted-dns.ts`, requests in `.verify/run/hosted-dns.log`). It grants `<org slug>.ployz.test` and signs certificates with a throwaway CA, so generated addresses deploy but resolve nowhere and fail TLS verification.
- Without `MAIL`, Cloud has no mail server and sends nothing, so invite dialogs say to send the link yourself. `MAIL=1` starts a Mailpit container and `scripts/verify/fake-postshiba.ts`, sets the four `POSTSHIBA_*`/`MAIL_FROM` variables, and points the Mailer at the fake through `PLOYZ_VERIFY_POSTSHIBA_ORIGIN`, which Cloud refuses in production. The fake answers PostShiba's send route, relays each mail into Mailpit and, like PostShiba, sends a repeated idempotency key only once. It also starts Inngest and the worker, since mail goes through the `mail/send` function. `.verify/run/info` prints the inbox as `mail: inbox <url>`; read messages there or through Mailpit's API (`/api/v1/search?query=to:<address>`). Sends are logged in `.verify/run/fake-postshiba.log`. Nothing reaches a real address.
- Polar is fake. Completing checkout cannot be verified here; `BILLING=1` only renders the billing UI.
- Without `FAKE_GITHUB`, GitHub is unreachable. `FAKE_GITHUB=1` starts `scripts/verify/fake-github.ts`, sets `PLOYZ_VERIFY_GITHUB_ORIGIN` so every GitHub API, web and codeload URL Cloud builds goes to it, including the Source, Add workflow and pull request checks links. It also starts Inngest and the worker so webhooks sync repositories. Cloud refuses that variable in production and logs the origin it uses at boot; `.verify/run/info` prints it as `github origin:`. The fake logs each request to `.verify/run/fake-github.log` and reads its fixture from `.verify/github.json`. Every start merges the current defaults into that file and writes it back: your values win, and default users, installations and repositories whose id the file lacks are added, so a deleted default comes back (set `"awaitsGrant": true` on a repository to hide it, `false` to grant it). `down.sh` keeps the file, so edits apply from the next `up.sh`. Users are ada (9001, Ada's GitHub account), grace (9002, linked to no Cloud account, not even the seeded Grace Hopper's, so her installs reach no Organization), bob (9003, Bob's GitHub account) and mallory (9004, an outside collaborator on acme who owns nothing, so Cloud refuses her connects with "Not an owner"). An Organization installation's `admins` own it and answer `/user/memberships/orgs/{org}` as admin; the other `users` only reach it. Installations are 7 on acme (account 5001; ada, grace, mallory; admins ada, grace) with acme/blog (public), acme/web, acme/docs (not yet granted) and acme/rules (the automatic deploy rule workflow, its branches real git commits); 8 on ada with ada/notes; 9 on hopper-labs (account 5003; grace, admin grace) with hopper-labs/compiler; and 10 on bob with bob/shop. A User installation's account id is its user's id, and webhook payloads carry it as `installation.account.id`. Under `FAKE_GITHUB` the seed links Ada's Organization to installations 7 and 8 and caches their granted repositories, as a sync leaves them, and creates Bob Bobson (bob@example.com, password `verify-bob-password`) with his own personal Organization, linked to installation 10 the same way. A link row is what grants an Organization an installation: the installation webhook records and syncs one but links no Organization, and `ployz github disconnect` drops a link. `/auth` has no email form, so `up.sh` signs Bob in through `POST /api/auth/sign-in/email`, keeps his cookie in `.verify/run/bob-cookie` and prints two `agent-browser` lines for a second session, `<session>-bob`, that land him on `/cloud/bob`. To sign him in again by hand, for example after a reseed (with `BILLING=1`, use the cookie name in `.verify/run/cookie-name` and add `--secure`):

  ```bash
  base=http://localhost:<port>; S=$(cat .verify/run/session)-bob
  c=$(curl -s -o /dev/null -D - -X POST $base/api/auth/sign-in/email -H 'content-type: application/json' -H "origin: $base" \
    -d '{"email":"bob@example.com","password":"verify-bob-password"}' | tr -d '\r' | sed -n 's/^set-cookie: better-auth\.session_token=\([^;]*\).*/\1/Ip')
  agent-browser --session $S cookies set better-auth.session_token "$c" --url $base --httpOnly --sameSite Lax
  agent-browser --session $S open $base/cloud
  ```

  Every repository has branches main and dev holding a Dockerfile and index.html, and any 40-hex sha resolves to those files, so seeded commits download too. **Connect GitHub** opens the fake install page; picking an installation sends the signed `installation` webhook and redirects to Cloud's `/api/github/callback` (the fixture's `app.afterInstall.callbackPath`) with `code`, `installation_id`, `setup_action` and `state`; Cloud records the installation and syncs its repositories, and only a link row grants them to an Organization. Set `callbackPath` to `null` to close the popup instead. Reload to see the synced repositories. The OAuth authorize page (`/login/oauth/authorize`, `?login=ada` skips the choice) redirects to `redirect_uri` with `code` and `state`, and `/login/oauth/access_token` swaps the code for a user token. Send any other webhook through the fake, signed with `verify-webhook-secret`: `POST /_fake/webhook` with `{"event":"installation_repositories","action":"added","installation":7,"repositories":["acme/docs"]}` (or `removed`, which drops the repository from every picker without a Refresh), or `{"event":"installation","action":"deleted","installation":7}`; `.verify/run/info` prints the curl line. An optional `sender` names the GitHub login the webhook comes from, and defaults to the installation's first user. Signing in with GitHub still goes to the real github.com.
  - `{"event":"installation","action":"suspend","installation":7}` suspends it: its token and its `access_tokens` call answer 403 and `GET /app/installations/7` carries `suspended_at`; `unsuspend` restores it.
  - `/_fake/install?installation_id=7&order=callback-first` redirects to the callback first and sends the `installation` webhook 700ms later, so Cloud sees the callback before the install.
  - `/_fake/install?installation_id=7&setup_action=update` redirects with `setup_action=update` and sends no webhook.
  - `{"event":"pull_request","action":"opened","installation":7,"repository":"acme/blog","number":5,"head_branch":"feature"}` creates or updates pull request 5, served at `/repos/acme/blog/pulls/5`; `synchronize` moves its head, `edited` with `"target_branch":"dev"` changes its base, `closed` takes `"merged":true`, and then the fake also sends the `push` of the merge commit to the base branch and moves that branch's head to it, as GitHub does, so merge-triggered deploys run.
  - A repository's optional `pullRequests` fixture field seeds pull requests: `[{"number":3,"head_branch":"dev","title":"Seeded"}]`.
  - `{"event":"push","installation":7,"repository":"acme/blog","ref":"refs/heads/main"}` sends a push of that branch's head.
  - `{"event":"check_suite","action":"completed","installation":7,"repository":"acme/blog","conclusion":"failure"}` sends a GitHub Actions check suite on the default branch head (`"head_sha"` overrides it), served at `/repos/acme/blog/check-suites/<id>`.
  - `POST /_fake/oidc` with `{"aud":"<audience>","repository_id":4242,"run_id":30001,"job_workflow_ref":"acme/blog/.github/workflows/ployz-build.yml@refs/heads/main"}` returns `{"token":"<RS256 JWT>"}` signed by the key at `/.well-known/jwks`, issued by the fake's origin.
  - The build workflow exists only where a repository's fixture `files` hold `.github/workflows/ployz-build.yml`; dispatches start runs at 30001 that stay `in_progress` (unless the repository holds the rule workflow and `FAKE_GITHUB_PLOYZ` names a CLI, which then runs the build: see verify-server's Rule builds) until `POST /_fake/run` with `{"repository":"acme/blog","run_id":30001,"status":"completed"}`, or until `{"event":"workflow_run","action":"completed","installation":7,"repository":"acme/blog","run_id":30001}` completes it and sends the `workflow_run` webhook that wakes Cloud's wait on it.

## Behavior reference

`docs/user/` describes shipped behavior from the user's point of view. Check a result against it before calling it right or wrong.
