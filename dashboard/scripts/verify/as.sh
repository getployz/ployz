#!/usr/bin/env bash
# Signs this checkout's agent-browser session in as one of the seeded people of organization ada, with the session
# cookie seed.ts wrote for them, and opens /cloud/ada/~, which also makes ada their active organization. A reseed keeps
# every cookie's value, so rerun this after one to sign the browser back in.
# Usage: scripts/verify/as.sh ada|grace|linus      ada owns it, grace is an admin, linus a member.
set -euo pipefail
dash=$(cd "$(dirname "$0")/../.." && pwd)
run=$dash/.verify/run
[ $# -eq 1 ] || set -- usage
case "$1" in
  ada) key=cookie ;;
  grace | linus) key=${1}Cookie ;;
  *) echo "usage: scripts/verify/as.sh ada|grace|linus" >&2; exit 2 ;;
esac
[ -s "$run/seed.json" ] || { echo "as.sh: no seed in $run; run scripts/verify/up.sh first" >&2; exit 1; }
cookie=$(node -e 'const v = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"))[process.argv[2]]; if (!v) process.exit(1); console.log(v)' "$run/seed.json" "$key") \
  || { echo "as.sh: seed.json has no $key; rerun scripts/verify/up.sh" >&2; exit 1; }
base=http://localhost:$(sed -n 's/^PORT=//p' "$run/env")
session=$(cat "$run/session")
name=$(cat "$run/cookie-name")
case "$name" in __Secure-*) secure=--secure ;; *) secure= ;; esac
agent-browser --session "$session" cookies set "$name" "$cookie" --url "$base" $secure --httpOnly --sameSite Lax
agent-browser --session "$session" open "$base/cloud/ada/~"
