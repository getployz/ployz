# Unpublished changes and Deploy

Edits to an Environment collect as unpublished changes until a user deploys them. The bottom bar shows them; **Details** lists them one row at a time; Deploy publishes them, and Deployments lists the history. Behavior: `docs/user/deploy/deployments.md`.

## Sub-features

- Bottom bar (`group "Bottom bar"`): with changes, a count ("2 changes", plus "· N not set" when a secret is missing), **Details**, the deploy button, **More change actions** (Save only, Deploy, keep other services, Discard all changes). The deploy button reads **Deploy next** while a Deploy is queued or running (production, because of the seeded Deploy), **Deploy** otherwise, **Save only** when only saving is allowed, **Add server** when the organization has none, and Deploying…, Preparing… or Saving… while busy. Without changes the bar shows an in-flight Deploy, a just-ended or failed one with **Dismiss**, or "Save #N not deployed".
- Details dialog "Environment changes": "N changes in production, not yet saved." ("saved, not deployed" after **Save only**, "N changes in production, M not yet saved." when both), textbox `Change message` (placeholder "Message (optional)"), `region "Changes"` with one row per change (`<service> <setting> before → after`) and an `Actions for <service> <setting>` menu holding **Discard** (and **Discard all of <node>**); footer **Discard all**, **Save only**, **Deploy changes**
- Deploy changes opens the new Deployment's page (`heading "#N · <message>"`)
- Deployments page: combobox `Service` (All services), `navigation "Deployments"` with rows like `link "#1 · Ship everything Queued · Deploys every service · by Ada Lovelace 3 minutes ago"`. A newer Deploy marks the older one Superseded.

## How to get to it (user POV)

Make an edit on the canvas, then click **Details** in the bottom bar. Reach history from the nav **Deployments** link.

## Driving it with agent-browser

```bash
agent-browser --session $S open http://localhost:<port>/cloud/ada/shop/production
agent-browser --session $S find role button click --name Details
agent-browser --session $S snapshot -i -c             # dialog "Environment changes", buttons "Actions for api Source" …
agent-browser --session $S open http://localhost:<port>/cloud/ada/shop/production/deployments
```

The seed leaves production with 2 api changes (Source traefik/whoami v1.10.3 → v1.11.0, `FEATURE_SEARCH`), so Details has rows before you edit anything.

## Gotchas

- Without `SERVERS`, **Deploy changes** is refused: the deploy reads the Servers first, and the toast says "Couldn't reach your servers. Try again. Nothing deployed." The changes stay. **Save only** still works. Driving a Deploy takes `SERVERS=1`, where it runs on the real Servers and the seed skips the queued Deploy, so the button reads **Deploy**.
- Every role deploys: Ada, Grace and Linus (a member) all get the same deploy button.
- Code: `dashboard/src/modules/deploy-approval/deploy-tap.server.ts` and `deploy-link.server.ts` (the refusal), `ENV/-components/canvas/BottomBar.tsx`, `ENV/-components/canvas/EnvironmentChangesReview.tsx`, `ENV/-components/canvas/useStoreChangeActions.tsx`, `ENV/deployments/`, `ENV/-components/DeploymentsList.tsx`.
