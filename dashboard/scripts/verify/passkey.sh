#!/usr/bin/env bash
# Gives the seeded owner a passkey the verify browser can sign with, so passkey-signed flows run end to end on
# SERVERS=N. `add` starts a WebAuthn virtual authenticator on this checkout's agent-browser tab (authenticator.mjs,
# stopped by down.sh), adds a passkey under Account, Passkeys and prints its check code. `trust` approves it from the
# run's CLI device, which every Server trusts, as `ployz device approve <code>` does for a person.
# Usage: scripts/verify/passkey.sh add | trust
set -euo pipefail
dash=$(cd "$(dirname "$0")/../.." && pwd)
wt=$(dirname "$dash")
run=$dash/.verify/run
[ -s "$run/session" ] || { echo "passkey.sh: no verify instance; run scripts/verify/up.sh first" >&2; exit 1; }
session=$(cat "$run/session")
base=http://localhost:$(sed -n 's/^PORT=//p' "$run/env")
ab() { agent-browser --session "$session" "$@"; }
# The newest passkey's check code while it waits for approval.
code() {
  for _ in $(seq 10); do
    found=$(ab snapshot | grep -oE 'ployz device approve [A-Za-z0-9-]+' | head -1 | cut -d' ' -f4)
    [ -n "$found" ] && { echo "$found"; return; }
    sleep 1
  done
  return 1; }

case "${1:-}" in
  add)
    # Starts the helper unless it runs, then adds a passkey under Account; true once the helper holds one more.
    held() { cat "$run/authenticator.credentials" 2>/dev/null || echo 0; }
    add_once() {
      if ! kill -0 "$(cat "$run/authenticator.pid" 2>/dev/null)" 2>/dev/null; then
        ab open "$base/cloud/ada/~/account" >/dev/null
        rm -f "$run/authenticator" "$run/authenticator.credentials"
        setsid nohup node "$dash/scripts/verify/authenticator.mjs" "$(ab get cdp-url)" "$base" "$run/authenticator" \
          > "$run/authenticator.log" 2>&1 < /dev/null &
        echo $! > "$run/authenticator.pid"
        for _ in $(seq 20); do [ -s "$run/authenticator.credentials" ] && break; sleep 0.5; done
        [ -s "$run/authenticator.credentials" ] || { cat "$run/authenticator.log" >&2; exit 1; }
      fi
      before=$(held)
      ab open "$base/cloud/ada/~/account" >/dev/null; ab wait --text "Passkeys" >/dev/null; sleep 2
      seeded=$(ab snapshot | grep -c ' · Added ' || true)
      # `find role` misses this button, so click it by its ref.
      ab click "@$(ab snapshot -i | grep -oE 'button "Add passkey" \[ref=e[0-9]+' | grep -oE 'e[0-9]+$')" >/dev/null
      for _ in $(seq 30); do [ "$(ab snapshot | grep -c ' · Added ' || true)" -gt "$seeded" ] && break; sleep 1; done
      [ "$(ab snapshot | grep -c ' · Added ' || true)" -gt "$seeded" ] || { echo "passkey.sh: no new passkey; see $run/authenticator.log" >&2; exit 1; }
      for _ in $(seq 6); do [ "$(held)" -gt "$before" ] && return 0; sleep 0.5; done
      return 1
    }
    # Now and then a passkey lands somewhere other than the helper's authenticator, and signing later finds none:
    # start a fresh helper and add again.
    for attempt in 1 2 3; do
      add_once && break
      [ "$attempt" = 3 ] && { echo "passkey.sh: the authenticator holds no new passkey; close the browser (agent-browser close) and run add again" >&2; exit 1; }
      echo "passkey.sh: the authenticator didn't keep that passkey; restarting it" >&2
      kill "$(cat "$run/authenticator.pid")" 2>/dev/null || true
      rm -f "$run/authenticator.pid"
    done
    # Its approve line shows only while a Server answers.
    code || echo "passkey.sh: added; no Server answered, so there is nothing to trust" >&2
    ;;
  trust)
    [ -s "$run/cluster" ] || { echo "passkey.sh: no cluster; run up.sh with SERVERS=N" >&2; exit 1; }
    ab open "$base/cloud/ada/~/account" >/dev/null; ab wait --text "Passkeys" >/dev/null
    check=$(code) || { echo "passkey.sh: no passkey waits for approval" >&2; exit 1; }
    "$wt/core/scripts/verify-cluster" cli "$(cat "$run/cluster")" -- device approve "$check" --yes
    ;;
  *) echo "usage: scripts/verify/passkey.sh add | trust" >&2; exit 2 ;;
esac
