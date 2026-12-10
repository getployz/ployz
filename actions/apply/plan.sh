#!/usr/bin/env bash
set -euo pipefail

marker='<!-- ployz-plan -->'
set +e
text=$(ployz plan --project "$PLOYZ_PROJECT" --env "$PLOYZ_ENV" --file "$PLOYZ_FILE" --out "$RUNNER_TEMP/ployz-plan.json")
code=$?
set -e

if [[ $code -eq 0 ]]; then
    title="**ployz.ts** plan for $PLOYZ_PROJECT / $PLOYZ_ENV, applied when this merges"
    body=$(printf '%s\n%s\n\n~~~text\n%s\n~~~\n' "$marker" "$title" "$text")
else
    body=$(printf '%s\n**ployz.ts** can'"'"'t be planned for %s / %s. The job log says why.\n' "$marker" "$PLOYZ_PROJECT" "$PLOYZ_ENV")
fi

comment=$(gh api --paginate "repos/$GITHUB_REPOSITORY/issues/$PR/comments" \
    --jq ".[] | select(.body | startswith(\"$marker\")) | .id" | head -n 1)
if [[ -n "$comment" ]]; then
    gh api --method PATCH "repos/$GITHUB_REPOSITORY/issues/comments/$comment" -f body="$body" >/dev/null
else
    gh api --method POST "repos/$GITHUB_REPOSITORY/issues/$PR/comments" -f body="$body" >/dev/null
fi

echo "$text"
exit "$code"
