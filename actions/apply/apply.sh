#!/usr/bin/env bash
set -euo pipefail

merged=$(gh api "repos/$GITHUB_REPOSITORY/commits/$GITHUB_SHA/pulls" \
    --jq '[.[] | select(.merged_at != null)][0] | select(. != null) | "\(.number) \(.head.sha) \(.head.ref)"')
if [[ -z "$merged" ]]; then
    echo "::error::$GITHUB_SHA came from no merged pull request, so no reviewed plan exists. Nothing staged; run ployz apply yourself."
    exit 1
fi
read -r number head branch <<<"$merged"

workflow=${PLOYZ_WORKFLOW%%@*}
workflow=${workflow##*/}
runs=$(gh api "repos/$GITHUB_REPOSITORY/actions/workflows/$workflow/runs?head_sha=$head&event=pull_request&status=success" |
    jq -r --arg branch "$branch" '[.workflow_runs[] | select(.head_branch == $branch)] | sort_by(-.run_number) | .[].id')

dir="$RUNNER_TEMP/ployz-merged"
for run in $runs; do
    if gh run download "$run" -R "$GITHUB_REPOSITORY" -n "ployz-plan-$number" -D "$dir" 2>/dev/null; then
        exec ployz apply --project "$PLOYZ_PROJECT" --env "$PLOYZ_ENV" --file "$PLOYZ_FILE" --plan "$dir/ployz-plan.json" --yes --confirm-destructive
    fi
done
echo "::error::Pull request #$number has no plan from its last commit. Re-run its check, then this job."
exit 1
