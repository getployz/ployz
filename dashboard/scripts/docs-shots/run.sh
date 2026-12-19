#!/usr/bin/env bash
set -euo pipefail
dash=$(cd "$(dirname "$0")/../.." && pwd)
shots=$dash/scripts/docs-shots/shots.json
images=$(cd "$dash/../docs/user/images" && pwd)
run=$dash/.verify/run

wanted=("$@")
for image in "${wanted[@]}"; do
  jq -e --arg image "$image" 'any(.[]; .image == $image)' "$shots" > /dev/null || { echo "run.sh: $image is not in shots.json" >&2; exit 1; }
done

[ ! -f "$run/session" ] || agent-browser --session "$(cat "$run/session")" close > /dev/null
env -u SERVERS -u FAKE_SERVERS -u FAKE_GITHUB -u BILLING -u MAIL VERIFY_IDLE_TIMEOUT=0 "$dash/scripts/verify/up.sh" > /dev/null
[ "${KEEP:-0}" = 1 ] || trap '"$dash/scripts/verify/down.sh" > /dev/null' EXIT
"$dash/scripts/verify/as.sh" ada > /dev/null
base=http://localhost:$(sed -n 's/^PORT=//p' "$run/env")
S=$(cat "$run/session")
ab() { agent-browser --session "$S" "$@" > /dev/null; }
ab set media dark reduced-motion

wait_for_first() {
  local found
  for _ in $(seq 90); do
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
      else at=$(wait_for_first "$(jq -r '.[0]' <<< "$value")" "$(jq -r '.[1]' <<< "$value")"); fi
      if [ "$kind" = click ]; then ab click "$at"; else ab scrollintoview "$at"; fi
      ;;
    press) ab press "$(jq -r . <<< "$value")" ;;
    type) ab keyboard type "$(jq -r . <<< "$value")" ;;
    wait) ab wait "$(jq -r . <<< "$value")" ;;
    text) ab wait --text "$(jq -r . <<< "$value")" ;;
    *) echo "run.sh: unknown step $kind" >&2; return 1 ;;
  esac
}

ab open "$base/cloud/ada/shop/production"
ab wait --text "acme.com" || ab reload

taken=() skipped=()
while IFS= read -r shot; do
  image=$(jq -r .image <<< "$shot")
  if [ ${#wanted[@]} -gt 0 ] && [[ " ${wanted[*]} " != *" $image "* ]]; then continue; fi
  needs=$(jq -r '.needs // [] | join(", ")' <<< "$shot")
  if [ -n "$needs" ]; then skipped+=("$image: needs $needs"); continue; fi
  ab set viewport 1280 "$(jq -r '.height // 800' <<< "$shot")"
  while IFS= read -r one; do step "$one"; done < <(jq -c '.steps[]' <<< "$shot")
  case $(jq -r '.element | type' <<< "$shot") in
    null) element= ;;
    array) element=$(wait_for_first "$(jq -r '.element[0]' <<< "$shot")" "$(jq -r '.element[1]' <<< "$shot")") ;;
    *) element=$(jq -r .element <<< "$shot"); ab wait "$element" ;;
  esac
  ab wait --fn "document.getAnimations().every(a => a.playState !== 'running')"
  if [ -n "$element" ]; then ab screenshot "$element" "$images/$image"; else ab screenshot "$images/$image"; fi
  taken+=("$image")
done < <(jq -c '.[]' "$shots")

[ ${#taken[@]} -eq 0 ] || printf 'took %s\n' "${taken[@]}"
[ ${#skipped[@]} -eq 0 ] || printf 'skipped %s\n' "${skipped[@]}"
