#!/usr/bin/env bash
# Run after scripts/verify/up.sh. Pass a local production build's port to check its split chunks.
set -euo pipefail
cd "$(dirname "$0")/../.."
export AGENT_BROWSER_DEFAULT_TIMEOUT=${AGENT_BROWSER_DEFAULT_TIMEOUT:-45000}
run=.verify/run
session=$(cat "$run/session")-wasm
base=http://localhost:${1:-$(sed -n 's/^PORT=//p' "$run/env")}
browser() { agent-browser --session "$session" "$@"; }
trap 'browser close >/dev/null; rm -f "$run/hold-wasm.js"' EXIT

cat > "$run/hold-wasm.js" <<'JS'
const originalFetch = window.fetch;
window.fetch = async (input, init) => {
  const url = input instanceof Request ? input.url : String(input);
  if (!window.wasmPending && new URL(url, location.href).pathname.endsWith(".wasm")) {
    window.wasmPending = true;
    await new Promise((resolve, reject) => {
      window.releaseWasm = resolve;
      window.failWasm = () => reject(new TypeError("Interrupted download"));
    });
  }
  return originalFetch(input, init);
};
JS
canvas=/cloud/ada/shop/production
browser --init-script "$PWD/$run/hold-wasm.js" open "$base/auth?callbackURL=$canvas"
github='window.wasmPending && [...document.querySelectorAll("main button:enabled")].some(b => b.textContent.includes("Continue with GitHub"))'
browser wait --fn "$github"
browser network route "**/auth/github*" --body '{}'
browser find role button click --name "Continue with GitHub"
browser wait --fn "location.pathname === '/auth/github' && new URLSearchParams(location.search).get('callbackURL') === '$canvas'"
browser network unroute
browser open "$base/device"
browser wait --fn "$github"

if [ -n "${1:-}" ]; then
  browser cookies set __Secure-better-auth.session_token "$(cat "$run/cookie")" --url https://localhost --secure --httpOnly --sameSite Lax
else
  browser cookies set better-auth.session_token "$(cat "$run/cookie")" --url "$base" --httpOnly --sameSite Lax
fi
browser open "$base/cloud/ada/~"
browser wait --fn 'window.wasmPending'
browser click '[aria-label="Sort projects"]'
browser wait '[role="listbox"]'

browser open "$base$canvas"
browser wait --fn 'window.wasmPending && document.querySelector(".react-flow__node") !== null'
browser find role button click --name Find
browser fill '[placeholder="Find a service, volume or config…"]' api
browser find role option click --name api
browser wait --fn 'location.pathname.includes("/services/")'
browser reload
browser wait --fn 'window.wasmPending && document.querySelector("[role=tab]") !== null'
browser find role tab click --name Deployments
browser wait --fn 'new URLSearchParams(location.search).get("tab") === "deployments"'

for finish in releaseWasm failWasm; do
  browser open "$base/cloud/ada/new"
  browser wait --fn 'window.wasmPending && document.querySelector("[aria-label=\"Choose a source\"]:enabled") !== null'
  browser find text "Docker image" click --exact
  browser fill '[aria-label="Container image"]' 'nginx:latest'
  browser wait --fn 'document.querySelector("button[type=submit]:disabled") && document.body.innerText.includes("Checking image")'
  browser eval "window.$finish()"
  browser wait 'a[href="https://hub.docker.com/_/nginx"]'
done
