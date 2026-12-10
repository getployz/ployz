#!/usr/bin/env bash
# Plans ployz.ts at this pull request's commit, saves the plan for the merge, and keeps one comment on the
# pull request up to date with it.
set -euo pipefail

marker='<!-- ployz-plan -->'
set +e
text=$(ployz plan --project "$PLOYZ_PROJECT" --env "$PLOYZ_ENV" --file "$PLOYZ_FILE" --out "$RUNNER_TEMP/ployz-plan.json" 2>&1)
code=$?
set -e

if [[ $code -eq 0 ]]; then
    title="**ployz.ts** plan for $PLOYZ_PROJECT / $PLOYZ_ENV, applied when this merges"
else
    title="**ployz.ts** can't be planned for $PLOYZ_PROJECT / $PLOYZ_ENV"
fi
body=$(printf '%s\n%s\n\n~~~text\n%s\n~~~\n' "$marker" "$title" "$text")

comment=$(gh api --paginate "repos/$GITHUB_REPOSITORY/issues/$PR/comments" \
    --jq ".[] | select(.body | startswith(\"$marker\")) | .id" | head -n 1)
if [[ -n "$comment" ]]; then
    gh api --method PATCH "repos/$GITHUB_REPOSITORY/issues/comments/$comment" -f body="$body" >/dev/null
else
    gh api --method POST "repos/$GITHUB_REPOSITORY/issues/$PR/comments" -f body="$body" >/dev/null
fi

echo "$text"
exit "$code"
