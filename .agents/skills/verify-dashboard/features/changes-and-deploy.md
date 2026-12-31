# Staged changes and Deploy

Entry: `/cloud/ada/shop/production` once connected (see [canvas-and-inspector.md](canvas-and-inspector.md)), and **Drafts** (`/cloud/ada/~/drafts`).

Files: `dashboard/src/modules/live-cluster/use-deploy.ts`, `ui/deploy-bar.tsx`, `ui/deploy-details.tsx`, `ui/signed-lines.tsx`, `deploy-summary.ts`, `deploy-plan.ts`, `live-cluster.server.ts`; staging is Cloud's `draft_patch` inbox (`dashboard/src/modules/drafts/`).

- Staging is the inbox the CLI shares: `ployz diff` shows what the canvas staged, and the canvas shows what `ployz set` staged. Check it in Postgres with `select kind, revision, patch from draft_patch`.
- The bottom bar shows `Staged N changes`, **Details**, **Discard** and **Deploy**, and above them why the last Deploy left its changes staged (`draft_patch.unshipped`).
- **Details** opens a panel (`?details=true`) with one line per Service. Each line opens onto its signed fields with the Service's ID, each URL's real host, Sealed values as secrets, the image by digest, each new volume with its Server, and each config file whole with control and bidi characters escaped. It keeps what was staged when it opened; later edits wait.
- **Deploy** prompts at once, with no card before it. It opens Details with the reason on top, and doesn't prompt, for a conflict, a secret of another Service, a hidden address, a silent Server that holds a Service it changes, a tag no registry answers, nothing left to deploy, or a removal alone, which signs nothing. **Deploy** in Details then goes ahead, except past a conflict or an unread tag. When reading tags outlasts the click (about 5 seconds), the **Use passkey** card asks for another.
- It asks the passkey once, then hands the signed plan to drive-deploy (Inngest, worker log `Drive ended.`). When every Server ran it, what it shipped leaves staging.
- A Remote MCP proposal (`draft_propose`) lands under **Drafts → Proposals**; **Stage** takes it into staging and **Review** opens its Environment.

## History

Entry: **History** in the Environment nav (`ENV/history.tsx`, `dashboard/src/modules/live-cluster/ui/history-page.tsx`). Click it: a full load asks to connect again.

- **Deploy on push** heads the page while a branch rule covers the Environment: what each push deploys, how the last push went, and `button "Turn off deploy on push from <repo> <branch>"`, which asks once more and then signs with the passkey.
- Per Service: **Versions** each Server keeps (digest, image, signed time, `Running` on the newest started), each but the running one with **Roll back to this**, and **Deploys** from every Server, each with a **Logs** link.
- **Roll back to this** stages the edits from the running spec to the kept one, says so in a toast, and shows `link "Review and deploy"` under the versions, which opens the canvas. Details shows it as an ordinary change, current value → kept value. A version that differs in a way no edit carries refuses in place with a line that says to roll back with `ployz`.
