# Organization: projects, servers and settings

The organization pages sit under `~`: Projects, Servers, Drafts (see [changes-and-deploy.md](changes-and-deploy.md)), Activity, Organization (settings, integrations, billing) and the per-user Account and Security. Behavior: `docs/user/account/`, `docs/user/servers/`.

## Sub-features

- Nav: **Projects**, **Servers**, **Drafts**, **Activity**, **Organization**, then `button "Open account menu"`.
- Projects (`/cloud/ada/~`): heading "Projects", link **New project**, then **Connect with passkey** until this visit connects. Once connected, one card per Project the Servers run a Service in, each with a link per Environment (`link "production"`). With none, "No projects yet".
- Servers (`/cloud/ada/~/servers`): a sub-rail (**Public networking**, **Private networking**, **Builds**), heading "Servers", **Name regions** (opens `dialog "Name regions"`, one textbox per region key, named by the key, then **Save names**; an empty name clears it. Names live only in Cloud's `region_name` table and show in place of the key on Cloud's pages; the Servers and `ployz server ls` keep the key), **Add server** (opens `dialog "Add a server"`, "Run this on any Linux server as root."). **Private networking** lists each Service's private address (`table "Private addresses"`, `<service>.internal` per Environment) once this visit connects. While the seeded pairing has no live Server: "Can’t reach your servers right now" (curly apostrophe), "Servers gone for good?" and **Forget them and start over.**, which opens "Forget all servers?" with **Forget servers**.
- Organization (`~/settings`, title "Organization"): rail links General, Members, Tokens, Permissions, GitHub, Backups, Registry logins, Trash, Agents (`?section=<name>`; Permissions isn't in the rail now, and its URL opens General), Integrations (`~/integrations`: Tailscale, Cloudflare, GitHub; Cloudflare isn't listed now), and Billing when billing is on. `?section=network` and `?section=builds` redirect to `~/servers/public-networking` and `~/servers/builds`. General has textbox `Display name` and Danger (**Forget servers**, **Delete organization**). Members has `combobox "Role of <name>"`, `Remove <name>`, **Leave**, and **Invite** under "Pending invites". Backups lists **Buckets**: **Add bucket** takes `Bucket URL`, `Region`, `Access key ID` and `Secret access key`, and **Save** asks the passkey, then refuses with "Make a recovery code first: ployz recovery rotate." until the Cluster has one (run it with `--connect` on a Server). A saved bucket needs a real https S3 endpoint, which the lab lacks. Registry logins: **Add login** asks the passkey first, then `Registry`, `Username`, `Token` and, for a registry Ployz doesn't know, a checkbox that enables **Save**; each row has `Remove <registry>`. Agents has **Make visitor key**, which remote MCP agents read the Servers with. Tokens lists tokens with **Revoke**, or "No tokens"; tokens are made with `ployz key add --ci`, not here.
- Billing (`~/billing`): needs `BILLING=1`; without it the page is a not-found with **Go home**.
- Account (`~/account`): Profile, notification switches (`switch "<event>: In-app"` / `": Email"`), and a Security row with **Open Security**.
- Security (`~/security`): "Passkeys and devices" (**Add passkey**), "Sessions", "Connected agents".
- `button "Open account menu"`: Account, Security, Switch organization (organizations, then **New organization**), theme radios System / Light / Dark, Home, Log out

## How to get to it (user POV)

Use the nav links **Projects**, **Servers**, **Drafts**, **Activity** and **Organization**, or the account menu.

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
