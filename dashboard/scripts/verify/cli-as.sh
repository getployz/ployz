#!/usr/bin/env bash
# Signs a ployz CLI in to this checkout's verify instance as one of the seeded people: runs `ployz --json login`,
# approves its code with that person's seed.json cookie as their browser would, and prints the PLOYZ_CONFIG to use.
# Its device is approved on no Server; on a verify-cluster run, approve it from an approved device or over SSH.
# Uses the ployz on PATH, or $PLOYZ_BIN. A reseed signs every CLI out; run this again after one.
# Usage: scripts/verify/cli-as.sh ada|grace|linus [CONFIG_DIR]      CONFIG_DIR defaults to .verify/run/cli-<person>
#   PLOYZ_CONFIG=$(scripts/verify/cli-as.sh grace) ployz key add --ci --env staging     the sign-in names its Cloud
set -euo pipefail
dash=$(cd "$(dirname "$0")/../.." && pwd)
run=$dash/.verify/run
case $# in 1 | 2) ;; *) set -- usage ;; esac
case "$1" in
  ada) key=cookie ;;
  grace | linus) key=${1}Cookie ;;
  *) echo "usage: scripts/verify/cli-as.sh ada|grace|linus [CONFIG_DIR]" >&2; exit 2 ;;
esac
[ -s "$run/seed.json" ] || { echo "cli-as.sh: no seed in $run; run scripts/verify/up.sh first" >&2; exit 1; }
json() { node -e 'let s = ""; process.stdin.on("data", (d) => (s += d)).on("end", () => { const v = process.argv[1].split(".").reduce((o, k) => o?.[k], JSON.parse(s || "null")); if (v == null) process.exit(1); console.log(v); })' "$1"; }
cookie=$(json "$key" < "$run/seed.json") || { echo "cli-as.sh: seed.json has no $key; rerun scripts/verify/up.sh" >&2; exit 1; }
url=$(sed -n 's/^APP_URL=//p' "$run/env")
dir=${2:-$run/cli-$1}
mkdir -p "$dir" && chmod 700 "$dir"
config=$dir/config.yaml
login() { env -u PLOYZ_KEY -u PLOYZ_LOGIN AI_AGENT=off PLOYZ_CONFIG="$config" PLOYZ_CLOUD_URL="$url" "${PLOYZ_BIN:-ployz}" --json login < /dev/null; }
# The cookie goes through a header file, never argv.
browser() { curl -fsS -H @<(printf 'Cookie: %s=%s\nOrigin: %s\nContent-Type: application/json\n' "$(cat "$run/cookie-name")" "$cookie" "$url") "$@"; }
first=$(login)
if [ "$(json status <<< "$first")" = signed_in ]; then echo "$config"; exit 0; fi
code=$(json code <<< "$first")
organization=$(browser "$url/api/auth/get-session" | json session.activeOrganizationId) \
  || { echo "cli-as.sh: $1's seeded session is signed out; rerun scripts/verify/up.sh" >&2; exit 1; }
browser -o /dev/null "$url/api/auth/device?user_code=$code"
browser -o /dev/null -d "{\"userCode\":\"$code\",\"organizationId\":\"$organization\"}" "$url/api/auth/device/approve"
# A second login redeems the approved sign-in without waiting for a passkey.
login > /dev/null
echo "$config"
