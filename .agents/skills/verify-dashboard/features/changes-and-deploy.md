# Staged changes and Deploy

Entry: `/cloud/ada/shop/production` once connected (see [canvas-and-inspector.md](canvas-and-inspector.md)), and **Drafts** (`/cloud/ada/~/drafts`).

Files: `dashboard/src/modules/live-cluster/ui/deploy-bar.tsx`, `ui/signed-lines.tsx`, `deploy-plan.ts`, `live-cluster.server.ts`; staging is Cloud's `draft_patch` inbox (`dashboard/src/modules/drafts/`).

- Staging is the inbox the CLI shares: `ployz diff` shows what the canvas staged, and the canvas shows what `ployz set` staged. Check it in Postgres with `select kind, revision, patch from draft_patch`.
- The bottom bar shows `Staged N changes`, **Discard** and **Deploy**.
- **Deploy** opens the approval: one line per signed field, with the Service's name as the Servers run it and its ID, each URL's real host, Sealed values as secrets, and secrets a change hands to another Service. **Images it runs** lists every signed image by digest. A conflict (a name the Servers run differently, a field someone deployed since, mixed copies) disables **Sign and deploy**.
- **Sign and deploy** asks the passkey once, then hands the signed plan to drive-deploy (Inngest, worker log `Drive ended.`). When every Server ran it, what it shipped leaves staging.
- A Remote MCP proposal (`draft_propose`) lands under **Drafts → Proposals**; **Stage** takes it into staging and **Review** opens its Environment.
