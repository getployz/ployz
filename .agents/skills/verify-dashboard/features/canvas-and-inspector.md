# Canvas and service inspector

Entry: `/cloud/ada/shop/production` (any `/cloud/<org>/<project>/<environment>`). Needs `SERVERS=N`: the canvas reads the Servers straight from the browser, so without real Servers nothing draws.

Files: `ENV/_canvas/route.tsx`, `ENV/_canvas/services/$serviceId.tsx`, `ENV/_canvas/resources/$resourceId.tsx`, and `dashboard/src/modules/live-cluster/` (`ui/connect-gate.tsx`, `ui/live-environment.tsx`, `ui/environment-canvas.tsx`, `ui/service-inspector.tsx`, `ui/volume-inspector.tsx`, `ui/add-service.tsx`).

## Connect

- Every page load shows **Connect with passkey** (`button "Connect with passkey"`) until this visit's browser key is trusted. Click it, then **Use passkey** on the identity step. The key lives in page memory only, so a full load (`open`, `reload`) asks again; navigate by clicking to keep it.
- Needs `scripts/verify/passkey.sh add` then `AI_AGENT=0 scripts/verify/passkey.sh trust` first. Between the two, Connect fails with the passkey untrusted.
- A Server that didn't answer shows in a banner at the top, with why.

## Canvas

- Each Service is a `link "<name> … <state>"` node; a staged one carries a pink `Staged`, `New` or `Removing` badge. Volumes on the Environment's Servers are their own nodes.
- **Add service** (`button "Add service"`) stages a new Service from a name and an image.

## Service inspector

- `textbox "Image"` stages on Enter or blur; `textbox "Start command"` (one argument per line) and `spinbutton "Replicas"` stage on blur.
- Variables: `textbox "Variable name"`, `textbox "Variable value"`, `checkbox "Secret"`, `button "Set variable"`; each row has **Unset**.
- Copies list each Server's copy; Versions lists the signed versions a Server keeps.
- **Discard changes to <name>** unstages the Service; **Remove <name>** stages its removal.
- Each staged edit remounts the inspector, so take a fresh `snapshot -i` before the next fill.
- The open inspector's shade covers the canvas and the bottom bar: close it (Escape, or click the shade) before **Deploy**.
