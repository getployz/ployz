# Environments

Projects and Environments: creating, renaming and deleting Projects; empty Environments and Copies of one; what a Copy gets and keeps secret; Sync between any two Environments; shutting down and deleting; what asks a person first (Approvals); an Environment's region; and PR Environments (previews). Service-level behavior inside an Environment is in [services.md](services.md); Deploy itself in [deploy.md](deploy.md).

Most entries are Config Store behavior, so a verify-dashboard run without Servers drives the panels (seed: project `shop` with `production`; `fix-api` (api, web) and `staging` (api, worker) copied from production, and `search` copied from staging; Ada owner, Grace admin, Linus member via `scripts/verify/as.sh`). Handles are in `.agents/skills/verify-dashboard/features/environments.md`. Add `SERVERS=1` for anything that must run, remove or wait on a Server. CLI entries also work Standalone on `verify-cluster up`, where `ployz …` means `scripts/verify-cluster cli "$run" -- …`. PR Environments need `FAKE_GITHUB=1`; whether the fake GitHub can open and merge a pull request is unconfirmed, so a verifier that can't drive one reports those entries as not run.

### ENV-01 List the organization's projects
- **Surface:** CLI
- **Reach:** `ployz project ls`, `ployz project ls --json`
- **Proof:** one row per Project, `shop` among them; after `ployz project rm` finishes, the Project is gone from the list
- **Needs:** 0 Machines · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard (CLI with `PLOYZ_CONFIG=$(scripts/verify/cli-as.sh ada)`)
- **Compat:** CLI→Cloud: read; none expected
- **Docs:** **undocumented** (only --help; cli/overview.md names it in passing)

### ENV-02 Create a project
- **Surface:** dashboard
- **Reach:** `/cloud/ada/~` → **New project** (`/cloud/ada/new`) → pick **GitHub repository**, **Docker image** or **Database**; also CLI `ployz project new demo`; MCP `project_create`
- **Proof:** the Project opens on its `production` canvas; `ployz env ls --project demo` lists `production` as default; `ployz env asks production --project demo` reads ask first for both; `ployz get @environment.region --project demo` shows the first Server's region (or none when any Server has no region); a taken name is refused
- **Needs:** 1 Machine · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard (SERVERS=1 for the region)
- **Compat:** CLI→Cloud: Config Store write
- **Docs:** deploy/github.md#add-a-service-from-a-repository

### ENV-03 Rename a project
- **Surface:** CLI
- **Reach:** `ployz project rename shop store`; also dashboard `/cloud/ada/shop/production/settings` → **Project** → **Name**; MCP `project_rename`
- **Proof:** `ployz project ls` lists `store`; the running services keep their containers (`ployz ps` IDs unchanged) because their Namespaces stay; a name another Project has is refused
- **Needs:** 1 Machine · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard (SERVERS=1 to show the containers stay)
- **Compat:** CLI→Cloud: Config Store write
- **Docs:** **undocumented** (only --help; account/agent-sidebar.md says only that the agent can rename one)

### ENV-04 Delete a project
- **Surface:** CLI
- **Reach:** `ployz project rm shop` (answer the prompt, or `--yes`); `--expect-version <V>`, `--detach`; also dashboard **Settings → Project → Delete this project** (type `shop`); MCP `project_remove`
- **Proof:** the command lists what goes (the default last) and asks; with `--json` and no terminal it exits with `confirmation_required` and the exact retry; once off the Machines it says `Moved Project shop and its Environments (…) to Trash.` with the date, `--json` reports `removal: trashed` with `deletes_at`, and `ployz project ls` drops it, and the Machines hold no containers of it (its volumes sit in each Server's trash); with a Machine powered off it exits 3 naming it and `removal: removing` lists `waiting_on`; a member gets **An owner or admin does this.**; from MCP, record whether it runs or comes back `needs a person` (account/organizations.md says an agent can't send that yes, account/agent-sidebar.md says the agent can remove a project: a docs conflict)
- **Needs:** 2 Machines · Volumes: Managed (ZFS) · Cloud: local Cloud
- **Drive:** verify-dashboard (SERVERS=2); verify-removal-marks
- **Compat:** Cloud→Server: removal Deployments; a 0.3.19 Server's removal needs a cell
- **Docs:** environments/environments.md#delete-a-project

### ENV-05 Change the project's default environment
- **Surface:** dashboard
- **Reach:** `/cloud/ada/shop/production/settings` → **Project** → **Default environment** → `staging`; also CLI `ployz env default staging`
- **Proof:** `/cloud/ada/shop` now redirects to `/cloud/ada/shop/staging`; `ployz env ls` marks staging default; commands without `--env` act on staging; production can now be deleted
- **Needs:** 0 Machines · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard
- **Compat:** none
- **Docs:** environments/environments.md#change-the-default-environment

### ENV-06 List a project's environments
- **Surface:** CLI
- **Reach:** `ployz env ls`, `ployz env ls --json`
- **Proof:** rows for production, fix-api, staging and search with COPIED FROM and default marks, and no PROTECTED column; a Copy still reads its COPIED FROM after its source is deleted; a removal in flight shows the removal Deployment and its status like `#4 running` under REMOVAL
- **Needs:** 0 Machines · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard
- **Compat:** none
- **Docs:** environments/environments.md#create-staging
### ENV-07 Start an empty environment
- **Surface:** dashboard
- **Reach:** Environment name in the top bar → **New environment** → Name `qa` → **Empty** → **Create environment**; also CLI `ployz env new qa`; MCP `environment_create` without `from`
- **Proof:** `qa`'s canvas is empty, with no services or variables, and `ployz env ls` lists it with no COPIED FROM; its region is the first Server's
- **Needs:** 0 Machines · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard
- **Compat:** none
- **Docs:** environments/environments.md#start-with-an-empty-environment
### ENV-08 Copy an environment
- **Surface:** dashboard
- **Reach:** **production** in the top bar → **New environment** → Name `staging2`, **Copy from** `production` → **Create environment**; also CLI `ployz env new staging2 --from production`; MCP `environment_create` with `from`
- **Proof:** staging2's canvas shows production's services, volumes and configs staged, not deployed, and `ployz diff --env staging2` lists them; the CLI prints `Staged, not deployed: …`; settings show **Copied from production** and `ployz env ls` shows it under COPIED FROM; a reference like `${{ postgres.PLOYZ_PRIVATE_DOMAIN }}` reads staging2's own `postgres`; after deploy, the copy's volume is empty (`ployz exec postgres --env staging2 -- psql -c '\dt'` lists none); deleting production leaves staging2 running with its label
- **Needs:** 1 Machine · Volumes: Managed (ZFS) · Cloud: local Cloud
- **Drive:** verify-dashboard (SERVERS=1 for the deploy)
- **Compat:** CLI→Cloud: Config Store write
- **Docs:** environments/environments.md#create-staging
### ENV-10 A copy starts with its secrets Not set
- **Surface:** CLI
- **Reach:** `ployz env new staging2 --from production`; then dashboard `api` → **Variables** → **Set value**
- **Proof:** the command prints `1 secret not set in staging2: api.env.SECRET_KEY` with the command to set it; the card reads `1 not set`; a deploy before **Set value** leaves the variable out and says so; a generated value gets a new value in the copy
- **Needs:** 1 Machine · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard (SERVERS=1, after `seed-sealed.ts` seals SECRET_KEY)
- **Compat:** none
- **Docs:** environments/environments.md#create-staging
### ENV-13 A copy gets its own generated address
- **Surface:** daemon
- **Reach:** production's `web` with a generated domain; `ployz env new staging2 --from production`, deploy it
- **Proof:** `ployz get web.domains --env staging2` shows `web-staging2.<cluster domain>`; `curl` on it answers from the copy while production's address answers from production; custom domains aren't copied; an empty environment's generated domains get no suffix
- **Needs:** 1 Machine · Volumes: none · Cloud: local Cloud · External: a real DNS name for HTTPS (Hosted DNS is fake `*.ployz.test` in the lab)
- **Drive:** verify-server
- **Compat:** none
- **Docs:** environments/environments.md#test-staging-at-its-own-address
### ENV-15 Sync a copy's changes into production
- **Surface:** dashboard
- **Reach:** `/cloud/ada/shop/production` → `button "Sync"` → `dialog "Sync from fix-api"` → untick one → **Sync 1 change**; also CLI `ployz env sync --from fix-api --plan`, then `ployz env sync --from fix-api --only web --skip api.env.DEBUG --yes`
- **Proof:** each row reads like `web TIMEOUT 30 → 60`, all ticked; production's canvas shows the ticked changes staged; the unticked one is listed again next time; nothing deploys until **Deploy**; replicas, limits, domains and the Git branch don't sync; a row either side changed after the dialog opened stays out and shows again as it is now while the rest land; `env never-sync`, `--to`, `--take`, `--undo`, `--close` and `--version` say what replaced them
- **Needs:** 0 Machines · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard
- **Compat:** CLI→Cloud: Config Store write
- **Docs:** environments/environments.md#sync-the-change-to-production

### ENV-16 Sync from any other environment
- **Surface:** dashboard
- **Reach:** Sync dialog → the environment picker in its title → `staging`; also CLI `ployz env sync --from fix-api --env staging`, `ployz env sync --from production --env fix-api`
- **Proof:** staging gets fix-api's changes staged, including what fix-api got from production; a copy brings in its source's changes the same way; syncing between two environments neither copied from the other works too
- **Needs:** 0 Machines · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard
- **Compat:** none
- **Docs:** environments/environments.md#bring-productions-changes-into-staging

### ENV-17 Secrets and generated values never sync
- **Surface:** CLI
- **Reach:** a sealed `TOKEN` added in fix-api; `ployz env sync --from fix-api --yes`; then `printf '%s\n' "$PROD_TOKEN" | ployz env sync --from fix-api --value api.env.TOKEN --yes`; also the dialog's secret row
- **Proof:** the row reads `api TOKEN: secret, value not shown`; without `--value`, production gets `TOKEN` **Not set** (card `TOKEN not set`) and its deploy skips it and warns; with `--value`, it arrives sealed with that value; a secret production already has is never listed; a generated variable arrives as `${{ secret(…) }}` and production makes its own value
- **Needs:** 1 Machine · Volumes: none · Cloud: no (Standalone)
- **Drive:** verify-server
- **Compat:** none
- **Docs:** environments/environments.md#sync-the-change-to-production

### ENV-22 Choose what asks first in an environment
- **Surface:** CLI
- **Reach:** `ployz env asks production`; `ployz env asks production --agent-deploys allow --destructive-deploys ask`, `--json`; also dashboard **Settings → Environment → Approvals**, rows **Agent deploys** and **Destructive deploys** (**Ask first** / **Allow**); as Linus try both; through `ployz mcp` look for a tool that changes them
- **Proof:** a new Environment (and a PR Environment) reads ask first for both; the change shows in `env asks`, in `ployz permissions --env production` and in the dashboard after reload; a flag left out keeps its value; Linus is refused; no agent tool changes them, and `environment_protect` is gone; `ployz env ls` has no PROTECTED column
- **Needs:** 0 Machines · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard
- **Compat:** CLI→Cloud
- **Docs:** environments/environments.md#choose-what-asks-first

### ENV-23 Agent deploys follow the environment's setting
- **Surface:** MCP
- **Reach:** with **Agent deploys** on **Ask first**, stage a change and call `deploy` through `ployz mcp`; also `ployz deploy` under `CLAUDECODE=1` with your own login, and again with `AI_AGENT=0`; switch **Agent deploys** to **Allow** and repeat; as Linus deploy to production from the dashboard and CLI
- **Proof:** on **Ask first** the agent's deploy returns an approval link and the `CLAUDECODE=1` run exits 4 with `approval_required`, while the `AI_AGENT=0` run is treated as yours; on **Allow** the agent login and the detected CLI run deploy, and a deploy that needs a signature the agent can't make still returns a link; Linus deploys with no **Request deploy** and nothing asked
- **Needs:** 1 Machine · Volumes: none · Cloud: local Cloud
- **Drive:** verify-server (`--cloud`); verify-dashboard SERVERS=1 for the member view
- **Compat:** CLI→Cloud
- **Docs:** account/permissions.md#who-counts-as-an-agent

### ENV-24 A CI key deploys without asking and can't destroy
- **Surface:** CLI
- **Reach:** as Linus make a CI key for production (`ployz key add --ci --env production`); with it, `ployz deploy` a change, then a staged `ployz service rm extra` and `ployz deploy`
- **Proof:** the key is made; the plain deploy runs without asking anyone; the removal is refused with `Needs changes:destroy: this deploy would remove Service extra. Have a member, owner or admin deploy it.`; **Organization → Tokens** shows no **Deploys without approval**
- **Needs:** 1 Machine · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard (SERVERS=1)
- **Compat:** none
- **Docs:** account/permissions.md#give-ci-one-job

### ENV-25 Set an environment's region
- **Surface:** CLI
- **Reach:** Machines labelled `region=fsn` and `region=syd`; `ployz env region fsn`, `ployz deploy --plan`, `ployz deploy`, `ployz env region --clear`, `ployz discard @environment.region`; also dashboard **Settings → Environment → Region → Runs in**; MCP `environment_setup` with `region`
- **Proof:** `--plan` prints `web → fsn` per service; after deploy, `ployz ps --sort machine` shows replicas only on fsn Machines, and one already there keeps its container ID; `ployz env region lhr` is refused with `error: No Server is in lhr. Regions: fsn, syd.` and stages nothing; `ployz diff` shows `@environment.region`; **Runs in** lists `Falkenstein · …` and a serverless region disabled; a service with its own counts keeps them
- **Needs:** 3 Machines · Volumes: none · Cloud: no (Standalone); local Cloud for the dashboard
- **Drive:** verify-server; verify-region-placement
- **Compat:** CLI→Cloud: an older `ployz` deploys with the region but `ployz get` and `ployz diff` don't show it
- **Docs:** services/regions.md#set-an-environments-region

### ENV-26 A new environment runs in the first server's region
- **Surface:** CLI
- **Reach:** label every Machine with a region (first enrolled `region=fsn`); `ployz env new qa`; `ployz get @environment.region --env qa`; then remove one Machine's label and `ployz env new qa2`
- **Proof:** `qa` reads `fsn`; `qa2` has no region because a Server has none; a copy reads its source's region when made and doesn't follow later changes; a sync doesn't copy the region
- **Needs:** 2 Machines · Volumes: none · Cloud: no (Standalone)
- **Drive:** verify-server
- **Compat:** none
- **Docs:** services/regions.md#a-new-environments-region

### ENV-27 Delete an environment
- **Surface:** CLI
- **Reach:** `ployz env rm staging` (prompt, or `--yes`), `--expect-version <V>`, `--detach`; also dashboard **Settings → Environment → Delete this environment** (type `shop/staging`); MCP `environment_remove`
- **Proof:** it says what goes, like `Removing shop/staging removes Service web.`, and asks; a stale `--expect-version` is refused naming the current one; once done, it says `Moved Environment shop/staging to Trash.`, `ployz env ls` drops it and its containers are gone from the Machines (volumes in each Server's trash); with a Machine off it exits 3 naming it and settings link to that Server; it's refused while it's the default, and a copy of it doesn't stop it; from MCP record `removed`/`removing` or `needs a person` (docs conflict, see ENV-04)
- **Needs:** 2 Machines · Volumes: Managed (ZFS) · Cloud: local Cloud
- **Drive:** verify-dashboard (SERVERS=2); verify-removal-marks
- **Compat:** Cloud→Server: removal Deployment
- **Docs:** environments/environments.md#delete-an-environment

### ENV-28 Shut an environment down and bring it back
- **Surface:** CLI
- **Reach:** `ployz env shutdown pr-142` (answer y, or `--yes`), then `ployz deploy --env pr-142`; also a preview's Sync **▾** → **Shut down until the next push** (type `shop/pr-142` when it has data)
- **Proof:** its containers and own volumes leave the Machines while `ployz env ls` still lists it with its settings; a push doesn't redeploy it; `ployz deploy --env pr-142` starts it fresh with empty databases and setup commands running again
- **Needs:** 1 Machine · Volumes: Managed (ZFS) · Cloud: local Cloud
- **Drive:** verify-dashboard (SERVERS=1)
- **Compat:** Cloud→Server: removal Deployment
- **Docs:** environments/preview-environments.md#shut-down-a-preview

### ENV-29 Turn on previews for a repository
- **Surface:** dashboard
- **Reach:** `/cloud/ada/shop/production/previews/<repositoryId>/settings` → **Set up previews** → **Start from**, **Limit**, **Who can deploy**, **Where previews run**; also CLI `ployz env pr acme/web --from production` for the start-from alone
- **Proof:** Save asks for a passkey once and a reload reads **Previews are on**, with no Protected Environment in the project; `ployz env pr` lists the repository with **PREVIEWS on** and its start-from; with no GitHub-deployed service there's nothing to set up
- **Needs:** 0 Machines · Volumes: none · Cloud: local Cloud · External: GitHub (FAKE_GITHUB=1 covers the connection)
- **Drive:** verify-dashboard (FAKE_GITHUB=1)
- **Compat:** none
- **Docs:** environments/preview-environments.md#turn-on-preview-environments
### ENV-31 A preview's build is refused in this version
- **Surface:** daemon
- **Reach:** previews on (ENV-29) with Servers; deploy a member's pull request from **Pull requests**
- **Proof:** the preview `pr-142` exists with its settings and check, but its Deployment fails at the build with `This server runs only builds an approved device starts.`; an image-only preview fails like a dashboard deploy with no passkey
- **Needs:** 1 Machine · Volumes: none · Cloud: local Cloud · External: GitHub (FAKE_GITHUB=1 if it can open a pull request)
- **Drive:** verify-dashboard (SERVERS=1, FAKE_GITHUB=1)
- **Compat:** Cloud→Server: Servers refuse unsigned builds Cloud starts
- **Docs:** environments/preview-environments.md#previews-dont-deploy-in-this-version

### ENV-32 What each pull request's preview gets
- **Surface:** dashboard
- **Reach:** open `/cloud/ada/shop/pr-142` after a member deploys pull request 142 as a preview; environment switcher
- **Proof:** the preview is a PR Environment named `pr-142`, copied from its start-from Environment, listed in the switcher and **Open now**; every service plans one replica (in the region with the most for per-region counts); a generated address reads `web-pr-142.<cluster domain>`; custom domains aren't copied; sealed variables read **Not set**; a copied database refuses the automatic deploy until a dashboard Deploy makes its password
- **Needs:** 1 Machine · Volumes: Managed (ZFS) · Cloud: local Cloud · External: GitHub (FAKE_GITHUB=1 if it can open a pull request)
- **Drive:** verify-dashboard (SERVERS=1, FAKE_GITHUB=1)
- **Compat:** none
- **Docs:** environments/preview-environments.md#what-each-pull-request-gets

### ENV-35 Show an environment to an agent
- **Surface:** MCP
- **Reach:** `ployz mcp` (stdio), remote `/mcp`, or the dashboard Agent sidebar: `environment_show` with `{"environment":"staging"}`
- **Proof:** returns staging's services with source and domains, volumes, configs, the staged-change count, broken references, the latest Deployment and what waits, the revision, and every Project with its Environments
- **Needs:** 0 Machines · Volumes: none · Cloud: local Cloud
- **Drive:** verify-dashboard
- **Compat:** none
- **Docs:** **undocumented** (account/agent-sidebar.md names **ployz environment show** only as a card title)

### ENV-36 Check what an environment still needs before it can deploy
- **Surface:** MCP
- **Reach:** `environment_setup` from `ployz mcp` or the Agent sidebar, in an Organization with no Servers, then with one, then with a repository service and no GitHub connection
- **Proof:** returns not ready with a dashboard page for each missing item (Servers, a Cluster Domain, GitHub), then ready once each is in place
- **Needs:** 1 Machine · Volumes: none · Cloud: local Cloud · External: GitHub (FAKE_GITHUB=1 covers it)
- **Drive:** verify-dashboard (SERVERS=1)
- **Compat:** none
- **Docs:** **undocumented**

### ENV-37 Removed branch verbs say what replaced them
- **Surface:** CLI
- **Reach:** `ployz env branch x`, `ployz env copy web`, `ployz env keep`
- **Proof:** each exits with an error and its replacement: `env branch is gone: Environments stand alone. Make a copy instead: ployz env new NAME --from ENV`; `env copy is gone: every Environment runs its own Services. To reach another Environment's Service, set its address as a variable: ployz set web.env.KEY=VALUE`; `env keep is gone: nothing closes an Environment for sitting idle.`
- **Needs:** 0 Machines · Volumes: none · Cloud: no (Standalone)
- **Drive:** verify-server
- **Compat:** none
- **Docs:** cli/overview.md#change-environments-from-the-cli

### ENV-38 Branches become stand-alone Environments on upgrade
- **Surface:** dashboard
- **Reach:** a Cloud on the release before this one with a Branch `fix-api` of production that copies `web` and uses production's `postgres` as a Live Node, a kept Branch and an idle one, all deployed; upgrade Cloud in place to this version
- **Proof:** each Branch is now an Environment with **Copied from production** and COPIED FROM in `ployz env ls`; a value it read from the Live Node is staged as a plain value holding production's address or value, and one that needed a secret reads **Not set**; nothing deployed and no Volume data was deleted (the Branch's containers and volumes are unchanged on the Machines until its next deploy); deploying it starts its own `postgres` on an empty volume
- **Needs:** 1 Machine · Volumes: Managed (ZFS) · Cloud: local Cloud
- **Drive:** verify-server (`verify-cluster up --cloud`, then upgrade Cloud in place)
- **Compat:** Cloud upgrade: the Config Store migration runs once on the existing store
- **Docs:** troubleshooting/deployments.md#my-branch-is-now-an-environment-of-its-own

### ENV-39 Restore a deleted project or environment from Trash
- **Surface:** dashboard
- **Reach:** delete `shop/staging`, then Organization **Settings → Trash** → **Restore**; also `ployz env restore staging --project shop`, `ployz project restore shop`; **Delete** (type `shop/staging`) deletes it for good; as an agent (MCP or `ployz login --agent`) try `delete_now`
- **Proof:** Trash lists it as `Environment · Deleted …` (or `Coming off your servers` while a Machine holds it) with `Kept until` 7 days on; Restore brings it back to `ployz env ls` with its settings, nothing running until `ployz deploy`; while in Trash `ployz env new staging` is refused `…is in Trash: restore it, or delete it for good first`; Delete removes it from Trash and frees the name; the agent is refused `Only a person can delete from Trash for good, in Ployz Cloud.`; a preview environment and a Store without Cloud delete for good at once
- **Needs:** 1 Machine · Volumes: Managed (ZFS) · Cloud: local Cloud
- **Drive:** verify-dashboard (SERVERS=1); verify-removal-marks
- **Compat:** Cloud→Server: removal Deployment
- **Docs:** environments/environments.md#get-a-deleted-one-back
