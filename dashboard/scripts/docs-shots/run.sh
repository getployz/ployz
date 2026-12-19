#!/usr/bin/env bash
# Retakes the docs/user screenshots listed in shots.json on the verify-dashboard seed.
# Usage: scripts/docs-shots/run.sh [IMAGE...]   every shot the seed can take, or only these
# A shot whose `needs` names something this run lacks (SERVERS=1, another seed app) is listed and skipped.
# KEEP=1 leaves the dashboard running afterwards.
set -euo pipefail
dash=$(cd "$(dirname "$0")/../.." && pwd)
shots=$dash/scripts/docs-shots/shots.json
images=$(cd "$dash/../docs/user/images" && pwd)
run=$dash/.verify/run

VERIFY_IDLE_TIMEOUT=0 "$dash/scripts/verify/up.sh" > /dev/null
[ "${KEEP:-0}" = 1 ] || trap '"$dash/scripts/verify/down.sh" > /dev/null' EXIT
"$dash/scripts/verify/as.sh" ada > /dev/null
base=http://localhost:$(sed -n 's/^PORT=//p' "$run/env")
S=$(cat "$run/session")
ab() { agent-browser --session "$S" "$@" > /dev/null; }
ab set viewport 1280 800
ab set media dark

# The first element in page order whose role is $1 and whose accessible name starts with $2, waiting up to 90s for it.
# A page open across a reseed can stay empty until reloaded, so it reloads once after 20s.
ref() {
  local found
  for second in $(seq 90); do
    if [ "$second" = 20 ]; then ab reload; fi
    found=$(agent-browser --session "$S" --json snapshot -i | jq -r --arg role "$1" --arg name "$2" '
      .data.refs | to_entries | sort_by(.key[1:] | tonumber)
      | map(select(.value.role == $role and (.value.name | startswith($name)))) | first | .key // empty')
    if [ -n "$found" ]; then echo "@$found"; return; fi
    sleep 1
  done
  echo "run.sh: no $1 named $2... on $(agent-browser --session "$S" get url)" >&2
  return 1
}

step() {
  local kind value
  kind=$(jq -r 'keys[0]' <<< "$1")
  value=$(jq -c --arg k "$kind" '.[$k]' <<< "$1")
  case $kind in
    open) ab open "$base$(jq -r . <<< "$value")" ;;
    click | show)
      local at
      if [ "$(jq -r type <<< "$value")" = string ]; then at=$(jq -r . <<< "$value")
      else at=$(ref "$(jq -r '.[0]' <<< "$value")" "$(jq -r '.[1]' <<< "$value")"); fi
      if [ "$kind" = click ]; then ab click "$at"; else ab scrollintoview "$at"; fi
      ;;
    press) ab press "$(jq -r . <<< "$value")" ;;
    type) ab keyboard type "$(jq -r . <<< "$value")" ;;
    wait) ab wait "$(jq -r . <<< "$value")" ;;
    *) echo "run.sh: unknown step $kind" >&2; return 1 ;;
  esac
}

wanted=("$@")
taken=() skipped=()
while IFS= read -r shot; do
  image=$(jq -r .image <<< "$shot")
  if [ ${#wanted[@]} -gt 0 ] && [[ " ${wanted[*]} " != *" $image "* ]]; then continue; fi
  needs=$(jq -r '.needs // [] | join(", ")' <<< "$shot")
  if [ -n "$needs" ]; then skipped+=("$image: needs $needs"); continue; fi
  while IFS= read -r one; do step "$one"; done < <(jq -c '.steps[]' <<< "$shot")
  ab wait 1500
  case $(jq -r '.element | type' <<< "$shot") in
    null) ab screenshot "$images/$image" ;;
    array) ab screenshot "$(ref "$(jq -r '.element[0]' <<< "$shot")" "$(jq -r '.element[1]' <<< "$shot")")" "$images/$image" ;;
    *) ab screenshot "$(jq -r .element <<< "$shot")" "$images/$image" ;;
  esac
  taken+=("$image")
done < <(jq -c '.[]' "$shots")

printf 'took %s\n' "${taken[@]}"
[ ${#skipped[@]} -eq 0 ] || printf 'skipped %s\n' "${skipped[@]}"
