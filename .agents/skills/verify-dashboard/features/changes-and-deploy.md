# Staged changes and Deploy

Entry: `/cloud/ada/shop/production` once connected (see [canvas-and-inspector.md](canvas-and-inspector.md)), and **Drafts** (`/cloud/ada/~/drafts`).

Files: `dashboard/src/modules/live-cluster/ui/deploy-bar.tsx`, `ui/signed-lines.tsx`, `deploy-summary.ts`, `deploy-plan.ts`, `live-cluster.server.ts`; staging is Cloud's `draft_patch` inbox (`dashboard/src/modules/drafts/`).

- Staging is the inbox the CLI shares: `ployz diff` shows what the canvas staged, and the canvas shows what `ployz set` staged. Check it in Postgres with `select kind, revision, patch from draft_patch`.
- The bottom bar shows `Staged N changes`, **Discard** and **Deploy**, and above them why the last Deploy left its changes staged (`draft_patch.unshipped`).
- **Deploy** opens the approval: one line per Service, a warning for each secret of another Service it hands over, and a line on a silent Server that holds a Service it changes.
- **Details**, closed at first, shows one line per signed field, with the Service's name as the Servers run it and its ID, each URL's real host, Sealed values as secrets, and secrets a change hands to another Service. **Images it runs** lists every signed image by digest. A config file's line gives its size, digest and text (first and last three lines past six, with the host of every URL anywhere in the file); **Config files** below opens each file whole with control and bidi characters escaped. **New volumes** names each first copy and its Server. A conflict (a name the Servers run differently, a field someone deployed since, mixed copies) disables **Deploy**.
- The approval's **Deploy** asks the passkey once, then hands the signed plan to drive-deploy (Inngest, worker log `Drive ended.`). When every Server ran it, what it shipped leaves staging.
- A Remote MCP proposal (`draft_propose`) lands under **Drafts → Proposals**; **Stage** takes it into staging and **Review** opens its Environment.

## History

Entry: **History** in the Environment nav (`ENV/history.tsx`, `dashboard/src/modules/live-cluster/ui/history-page.tsx`). Click it: a full load asks to connect again.

- Per Service: **Versions** each Server keeps (digest, image, signed time, `Running` on the newest started), each but the running one with **Roll back to this**, and **Deploys** from every Server.
- **Roll back to this** stages the edits from the running spec to the kept one and shows a toast with `link "Review and deploy"`. The approval shows it as an ordinary change, current value → kept value. A version that differs in a way no edit carries refuses with a toast that says to roll back with `ployz`.
