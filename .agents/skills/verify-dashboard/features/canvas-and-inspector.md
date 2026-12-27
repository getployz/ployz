# Canvas and service inspector

Entry: `/cloud/ada/shop/production` (any `/cloud/<org>/<project>/<environment>`). Needs `SERVERS=N`: the canvas reads the Servers straight from the browser, so without real Servers nothing draws.

Files: `ENV/_canvas/route.tsx`, `ENV/_canvas/services/$serviceId.tsx`, `ENV/_canvas/resources/$resourceId.tsx`, and `dashboard/src/modules/live-cluster/` (`ui/connect-gate.tsx`, `ui/live-environment.tsx`, `ui/environment-canvas.tsx`, `ui/service-inspector.tsx`, `ui/service-settings.tsx`, `ui/volume-inspector.tsx`, `ui/add-service.tsx`, `ui/add-from-github.tsx`, `ui/add-template.tsx`, `ui/domains-section.tsx`, `ui/config-files-section.tsx`; the template catalog is `core/crates/ployz-sdk/templates.json`, which `templates.ts` and `ployz template` read).

## Connect

- Every page load shows **Connect with passkey** (`button "Connect with passkey"`) until this visit's browser key is trusted. Click it, then **Use passkey** on the identity step. The key lives in page memory only, so a full load (`open`, `reload`) asks again; navigate by clicking to keep it.
- Needs `scripts/verify/passkey.sh add` then `AI_AGENT=0 scripts/verify/passkey.sh trust` first. Between the two, Connect fails with the passkey untrusted.
- The canvas opens once a Server answers. A banner at the top names each one still connecting and each that didn't answer, with why. **Deploy**, sealing a secret and **Add from template** wait until every dial has ended, at most about 10 seconds after an offline Server's dial began.

## Canvas

- Each Service is a `link "<name> … <state>"` node; a staged one carries a pink `Staged`, `New` or `Removing` badge. Volumes on the Environment's Servers are their own nodes.
- **Add service** (`button "Add service"`) stages a new Service from a name and an image.
- **Add from GitHub** (`button "Add from GitHub"`) needs `FAKE_GITHUB=1` to list a repository; without it the dialog says no GitHub account is connected. Pick with `combobox "Repository"`, `"Branch"` and `"Folder"`, then **Stage service**. acme/web has `/apps/site` with a Dockerfile and `/apps/api` without. The card and the inspector's **Source** show the pick. **Deploy** signs the settings and deploy on push in one tap, and the first build needs real Servers (`verify-cluster up --cloud-attach`, built with `ployzd/verify-faults` to reach the fake GitHub).
- **Add from template** (`button "Add from template"`) lists one `radio "<name> <summary>"` per catalog entry, such as `radio "Nginx …"` and `radio "Redis …"`. A template with a volume asks for the Server that keeps its data (`radio "machine-1"`, one per reached Server; none with one Server), and its button reads **Stage and make its volume**: it stages every Service, then asks the passkey for only the Services that mount the new volume. A template without one stages and toasts. Generated passwords are sealed in the browser and show as `(secret)`. Check a first copy with `verify-cluster exec <cluster.json> machine-N -- docker volume ls`.

## Service inspector

- `textbox "Image"` stages on Enter or blur; `textbox "Start command"` (one argument per line) and `spinbutton "Replicas"` stage on blur.
- Variables: `textbox "Variable name"`, `textbox "Variable value"`, `checkbox "Secret"` (ticked for a new name, unticked for one that is readable now, disabled for `PORT`), `button "Set variable"`; each row has **Unset**, and a readable one `button "Make <KEY> secret"`.
- Domains: `textbox "Domain"`, `textbox "Container port"` (80 by default; adminer listens on 8080), **Add domain** and **Generate domain**, which reserves the organization's cluster domain on first use (`<org>.ployz.test` from the fake Hosted DNS) and stages `<service>-<environment>-<project>.<domain>`. Each domain row has **Remove**. TLS can't complete here; check a deployed host with `verify-cluster exec <cluster.json> machine-N -- curl -s -H 'Host: <host>' http://127.0.0.1/`.
- Config files: **Add config file** opens `textbox "Name"`, `textbox "Mounted at"` and `textbox "Content"`, then **Stage file**; each file row has **Edit** (content only) and **Remove**. Check a deployed file's digest with `docker exec <container> sha256sum <target>` against the `sha256` in Details.
- Settings stage as Patch edits: **Healthcheck** (`combobox "Healthcheck"`, then path and port or a command, staged by `button "Stage healthcheck"`), **Limits** (`textbox "CPU"` in vCPUs, `textbox "Memory"` in GB), **Restarts and stops** (`combobox "Restart policy"`, `combobox "Stop signal"`, `textbox "Stop grace period"`), **Deploys** (`combobox "Update order"`, `textbox "Pre-deploy command"`, staged by `button "Stage pre-deploy command"`) and **Region** (`combobox "Region"`, listing the regions the reached Servers report; a Service with counts per region shows **Copies by region** instead). Dropdowns stage on pick and number boxes on Enter or blur; the section heading then reads `<name> Staged`.
- Copies list each Server's copy; Versions lists the signed versions a Server keeps.
- **Discard changes to <name>** unstages the Service; **Remove <name>** stages its removal.
- Each staged edit remounts the inspector, so take a fresh `snapshot -i` before the next fill.
- The open inspector's shade covers the canvas and the bottom bar: close it (Escape, or click the shade) before **Deploy**.
