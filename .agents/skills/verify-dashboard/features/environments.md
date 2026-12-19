# Environments: New environment, Copied from and Sync

Environments stand alone. **New environment** makes one as a Copy of another Environment of the Project, whose Services, Volumes, Configs and plain variables arrive as staged changes, not deployed, with secrets Not set; or Empty. A Copy remembers what it was copied from as a label only. **Sync** brings another Environment's changes into this one. Behavior: `docs/user/environments/environments.md`.

## Sub-features

- Switcher: `button "Environment: production"` opens a list of `option "<name>"` in the Store's order, with notes in the name (shop: `option "fix-api"`, `option "production, default"`, `option "search"`, `option "staging"`; other notes are `merged`, `deleting`, `deletion pending`, `off your servers`), then `option "New environment"`. A Project with pull request previews (blog) adds a Pull requests group: `option "#140 Change 140, Not deployed"` … `option "All pull requests"`.
- New environment: `dialog "New environment"` with `textbox "Name"`, `radio "Copy from …"` (checked when there is an Environment to copy) holding `combobox "Environment to copy"` (defaults to the Environment it was opened from, or the first one when that is being deleted; Environments being deleted aren't listed), `radio "Empty No services or variables."`, **Cancel**, **Create environment**. Create opens the new Environment's canvas.
- After a Copy: every node reads `link "<service>, New, Not deployed"`, the bottom bar counts the changes and `N not set`, and a toast reads "Staged, not deployed" with "1 secret is Not set: SECRET_KEY." An Empty one shows no toast.
- Copied from: `/<env>/settings` is the Project's Settings page; its `region "Environments"` lists one row per Environment, a Copy's hinted `Copied from <source>`. Clicking a row, or opening `/<env>/settings?environment=<name>`, opens the sheet `dialog "<name>"` ("Environment settings"): `region "Environment"` with `link "<source>"` (plain text once the source is gone), then Approvals, Region, Automatic deploys and Danger (**Delete environment**). Without a Copy or an applied `ployz.ts` there is no `region "Environment"`.
- Sync: `button "Sync"` (top right of the canvas, shown when the Project has another Environment) opens `dialog "Sync from <env>"` with `combobox "Environment to sync from"` (only when there are two or more to pick from), preset to the Environment this one was copied from while it still exists, else the first other one; **Sync N changes**, toast `Synced N changes from <env>`. A sealed row asks for `textbox "<env>'s value of <KEY>"`. When nothing differs it reads `<env> already matches <from>.` with only **Done**. On a pull request Environment the button can read Shutting down, Off or Shutdown failed, beside `button "More sync actions"`.

## How to get to it (user POV)

Open the Environment breadcrumb and pick **New environment**. Name it, keep **Copy from** on the Environment you want, or pick **Empty**, then **Create environment**. Settings shows what a Copy was copied from.

## Driving it with agent-browser

```bash
agent-browser --session $S open http://localhost:<port>/cloud/ada/shop/production
agent-browser --session $S snapshot -i               # button "Environment: production" [ref=eN]
agent-browser --session $S click @eN
agent-browser --session $S snapshot -i               # option "New environment" [ref=eM]
agent-browser --session $S click @eM                  # dialog "New environment"
agent-browser --session $S snapshot -i               # textbox "Name", radio "Empty …", button "Create environment"
agent-browser --session $S fill @<name> review-app
agent-browser --session $S click @<create>            # lands on /cloud/ada/shop/review-app with the toast
```

## Gotchas

- Seeded state: `fix-api` is a Copy of production with 2 edits (api `LOG_LEVEL`, web start command), and production moved on after it, so Sync from production on a fresh seed lists 3 changes on fix-api (api image, `FEATURE_SEARCH`, `LOG_LEVEL`); Sync never removes, so the start command isn't one. Each edit you make to production adds one. `staging` is a Copy of production and `search` a Copy of staging, synced into staging then changed again.
- Without `SERVERS`, production's `SECRET_KEY` is sealed to the fake Cluster's key, so every Copy of it lists `SECRET_KEY` Not set.
- Pressing Enter with focus on a radio doesn't submit; click **Create environment**.
- An Empty Environment waits for the Servers' region to be read before **Create environment** is enabled; a Copy takes its source's region and doesn't wait.
- Code: `dashboard/src/components/shell/create-environment-dialog.tsx`, `dashboard/src/components/shell/environment-breadcrumbs.tsx`, `ENV/-components/project-environments.tsx`, `ENV/-components/store-settings.tsx`, `ENV/-components/sync/` (SyncButton, SyncDialog), `dashboard/src/modules/config-store/store-sync.ts`.
