#!/usr/bin/env bash
# Applies the plan saved on the merged pull request's last commit, as its comment showed it. ployz refuses it
# if ployz.ts or the Environment changed since. A push with no pull request applies the file as it is, and
# anything it removes waits for someone to run ployz apply.
set -euo pipefail

merged=$(gh api "repos/$GITHUB_REPOSITORY/commits/$GITHUB_SHA/pulls" \
    --jq '[.[] | select(.merged_at != null)][0] | select(. != null) | "\(.number) \(.head.sha)"')
if [[ -z "$merged" ]]; then
    exec ployz apply --project "$PLOYZ_PROJECT" --env "$PLOYZ_ENV" --file "$PLOYZ_FILE"
fi
read -r number head <<<"$merged"

workflow=${PLOYZ_WORKFLOW%%@*}
workflow=${workflow##*/}
run=$(gh run list -R "$GITHUB_REPOSITORY" --workflow "$workflow" --commit "$head" --event pull_request \
    --status success --limit 1 --json databaseId --jq '.[0].databaseId // empty')
if [[ -z "$run" ]]; then
    echo "::error::Pull request #$number has no plan from its last commit. Re-run its check, then this job."
    exit 1
fi

dir="$RUNNER_TEMP/ployz-merged"
gh run download "$run" -R "$GITHUB_REPOSITORY" -n ployz-plan -D "$dir"
ployz apply --file "$PLOYZ_FILE" --plan "$dir/ployz-plan.json" --yes
