# Environments: New environment, Copied from and Sync

Environments stand alone. **New environment** makes one as a Copy of another Environment of the Project, whose Services, Volumes, Configs and plain variables arrive as staged changes, not deployed, with secrets Not set; or Empty. A Copy remembers what it was copied from as a label only. **Sync** brings another Environment's changes into this one. Behavior: `docs/user/environments/environments.md`.

## Sub-features

- Switcher: `button "Environment: production"` opens a list of `option "<name>"` in the Store's order, with notes in the name (`option "production, default"`, `option "pr-142, deleting"`, `option "pr-146, merged"`), then `option "New environment"`.
- New environment: `dialog "New environment"` with `textbox "Name"`, `radio "Copy from …"` (checked when there is an Environment to copy) holding `combobox "Environment to copy"` (defaults to the Environment it was opened from; Environments being deleted aren't listed), `radio "Empty No services or variables."`, **Cancel**, **Create environment**. Create opens the new Environment's canvas.
- After a Copy: every node reads `link "<service>, New, Not deployed"`, the bottom bar counts the changes and `N not set`, and a toast reads "Staged, not deployed" with "1 secret is Not set: SECRET_KEY." An Empty one shows no toast.
- Copied from: Settings → Environment (`/<env>/settings`) has `region "Environment"` with the row "Copied from" and `link "<source>"`, or the name as plain text once the source is gone. An Environment that isn't a Copy has no such section.
- Sync: `button "Sync"` (top right of the canvas, shown when the Project has another Environment) opens `dialog "Sync from <env>"` with `combobox "Environment to sync from"`, preset to the Environment this one was copied from while it still exists, else the first other one; **Sync N changes**.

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

- Seeded state: `fix-api` is a Copy of production with 2 edits (api `LOG_LEVEL`, web start command), and production moved on after it, so Sync from production on fix-api lists 3 changes. `staging` is a Copy of production and `search` a Copy of staging, synced into staging then changed again.
- Without `SERVERS`, production's `SECRET_KEY` is sealed to the fake Cluster's key, so every Copy of it lists `SECRET_KEY` Not set.
- Pressing Enter with focus on a radio doesn't submit; click **Create environment**.
- An Empty Environment waits for the Servers' region to be read before **Create environment** is enabled; a Copy takes its source's region and doesn't wait.
- Code: `dashboard/src/components/shell/create-environment-dialog.tsx`, `dashboard/src/components/shell/environment-breadcrumbs.tsx`, `ENV/-components/store-settings.tsx`, `ENV/-components/sync/` (SyncButton, SyncDialog).
