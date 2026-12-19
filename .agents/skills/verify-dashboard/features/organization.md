# Organization: projects, servers and settings

The organization pages sit under `~`: Projects, Servers, Activity, Organization (settings, integrations, billing) and the per-user Account and Security. Behavior: `docs/user/account/`, `docs/user/servers/`.

## Sub-features

- Nav: **Projects**, **Servers**, **Activity**, **Organization**, then `button "Open account menu"`.
- Projects (`/cloud/ada/~`): heading "Projects", link **New project**, `region "Projects controls"` with textbox `Search projects` and combobox `Sort projects` (Recent activity, Created, Name (A–Z); stored in `?sort=`), one card link per project (`link "shop Services production 5 services"`, `link "blog Services production 1 service"`; with `FAKE_SERVERS=1` the label reads `N/5 services online`). A search with no match shows "No matching projects".
- Servers (`/cloud/ada/~/servers`): a sub-rail (**Public networking**, **Private networking**, **Builds**), heading "Servers", **Add server** (opens `dialog "Add a server"`, "Run this on any Linux server as root."). While the seeded pairing has no live Server: "Can’t reach your servers right now" (curly apostrophe), "Servers gone for good?" and **Forget them and start over.**, which opens "Forget all servers?" with **Forget servers**.
- Organization (`~/settings`, title "Organization"): rail links General, Members, Tokens, Permissions, GitHub, Backups, Trash (`?section=<name>`), Integrations (`~/integrations`: Tailscale, Cloudflare, GitHub), and Billing when billing is on. `?section=network` and `?section=builds` redirect to `~/servers/public-networking` and `~/servers/builds`. General has textbox `Display name` and Danger (**Forget servers**, **Delete organization**). Members has `combobox "Role of <name>"`, `Remove <name>`, **Leave**, and **Invite** under "Pending invites". Tokens lists tokens with **Revoke**, or "No tokens"; tokens are made with `ployz key add --ci`, not here.
- Billing (`~/billing`): needs `BILLING=1`; without it the page is a not-found with **Go home**.
- Account (`~/account`): Profile, notification switches (`switch "<event>: In-app"` / `": Email"`), and a Security row with **Open Security**.
- Security (`~/security`): "Passkeys and devices" (**Add passkey**), "Sessions", "Connected agents".
- `button "Open account menu"`: Account, Security, Switch organization (organizations, then **New organization**), theme radios System / Light / Dark, Home, Log out

## How to get to it (user POV)

Use the nav links **Projects**, **Servers**, **Activity** and **Organization**, or the account menu.

## Driving it with agent-browser

```bash
agent-browser --session $S open 'http://localhost:<port>/cloud/ada/~'
agent-browser --session $S open 'http://localhost:<port>/cloud/ada/~/servers'
agent-browser --session $S open 'http://localhost:<port>/cloud/ada/~/settings?section=members'
```

## Gotchas

- Quote URLs that contain `~`, or the shell expands them.
- **Add server** shows the install line for a real machine. Here, verify only the dialog. Pairing a real server takes `SERVERS=1` or `core/`.
- **Forget servers** deletes the seeded pairing. Open its dialog, don't confirm it, unless forgetting is what you verify.
- The "Waiting for a server that holds your cluster’s key" state (with `ployz recover`) and the "Sealed values are locked" alert (**Start over**, **Recover**) need Servers that await a sealing key. The seed never reaches either; read `servers/-components/servers-unreachable.tsx` and `sealing-alerts.tsx` instead.
- Code: `dashboard/src/routes/_protected/cloud/$organizationSlug/_org/~/`, `_org/-components/` (members, tokens, trash), `dashboard/src/components/shell/DashboardAccountMenu.tsx`, `dashboard/src/components/shell/dashboard-navigation-model.ts`.
