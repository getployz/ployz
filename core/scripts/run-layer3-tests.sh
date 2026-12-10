#!/usr/bin/env bash
set -euo pipefail

# An interrupted run can leave testkit containers behind. Remove them with:
#   docker rm -f $(docker ps -aq -f label=dev.ployz.testkit=true)

log_dir=${PLOYZ_LAYER3_LOG_DIR:-target/layer3-logs}
mkdir -p "$log_dir"
failed=0

# Build an image of this checkout unless the caller passes one.
if [ -z "${PLOYZ_TESTKIT_IMAGE:-}" ]; then
    PLOYZ_TESTKIT_IMAGE=$(scripts/testkit-image.sh "ployz-testkit-checkout:layer3-$$")
    export PLOYZ_TESTKIT_IMAGE
    trap 'docker image rm "$PLOYZ_TESTKIT_IMAGE" >/dev/null 2>&1 || true' EXIT
fi

# Each suite gets 5 minutes unless its call sets SUITE_TIMEOUT. --nocapture
# prints each failure as it happens, so a killed suite keeps its diagnostics.
run_suite() {
    local name=$1 started=$SECONDS status=0 result
    shift
    set -- "$@" --nocapture
    printf '\n== %s\n' "$name"
    printf 'Reproduce: '
    printf '%q ' "$@"
    printf '\n'
    timeout --kill-after=10s "${SUITE_TIMEOUT:-5m}" "$@" 2>&1 | tee "$log_dir/$name.log" || status=$?
    result=passed
    if [ "$status" -ne 0 ]; then
        result="failed (exit $status)"
        failed=1
        printf '%s %s; see %s/%s.log\n' "$name" "$result" "$log_dir" "$name" >&2
    fi
    printf '| %s | %s | %ss |\n' "$name" "$result" "$((SECONDS - started))" | tee -a "$log_dir/results.md"
}

printf '| Suite | Result | Duration |\n|---|---|---|\n' > "$log_dir/results.md"

timeout --kill-after=10s 10m cargo test --locked --no-run \
    --package ployz \
    --package ployz-testkit \
    --package ployzd \
    --package ployzd-core \
    --package ployzd-api \
    --tests \
    --lib 2>&1 | tee "$log_dir/compile.log"

# Seven cluster tests of real builds: ~12 minutes locally, the policy test alone 4-6.
SUITE_TIMEOUT=20m run_suite build_layer3 cargo test --locked --no-fail-fast \
    --package ployz \
    --test integration build_layer3:: \
    -- --ignored --test-threads=1

run_suite service_cluster cargo test --locked --no-fail-fast --package ployz \
    --test integration service_cluster:: \
    -- --ignored --test-threads=1

run_suite internal_dns_cluster cargo test --locked --no-fail-fast --package ployz \
    --test integration internal_dns_cluster:: \
    -- --ignored --test-threads=1

# The three-Machine projection case alone takes about 5 minutes.
SUITE_TIMEOUT=10m run_suite ingress_cluster cargo test --locked --no-fail-fast --package ployz \
    --test integration ingress_cluster:: \
    -- --ignored --test-threads=1

run_suite drain_cluster cargo test --locked --no-fail-fast --package ployz \
    --test integration drain_cluster:: \
    -- --ignored --test-threads=1

run_suite operator_cluster cargo test --locked --no-fail-fast --package ployz \
    --test integration operator_cluster:: \
    -- --ignored --test-threads=1

run_suite volume_layer3 cargo test --locked --no-fail-fast --package ployz \
    --test integration volume_layer3:: \
    -- --ignored --test-threads=1

run_suite workflow_layer3 cargo test --locked --no-fail-fast --package ployz \
    --test integration workflow_layer3:: \
    -- --ignored --test-threads=1

run_suite store_deploy_cluster cargo test --locked --no-fail-fast --package ployz \
    --test integration store_deploy_cluster:: \
    -- --ignored --test-threads=1

# Ten certificate cases at 15-180 seconds each; about 15 minutes locally.
SUITE_TIMEOUT=20m run_suite certificates_cluster cargo test --locked --no-fail-fast --package ployz \
    --test integration certificates_cluster:: \
    -- --ignored --test-threads=1

run_suite cluster cargo test --locked --no-fail-fast \
    --package ployz-testkit \
    --test cluster \
    -- --ignored --test-threads=1

run_suite replicated_store cargo test --locked --no-fail-fast --package ployzd-core --lib \
    corrosion::integration_tests::replicated_store_preserves_partial_and_contradictory_observations \
    -- --ignored --exact --test-threads=1

run_suite deploy_execution cargo test --locked --no-fail-fast --package ployz --lib \
    deploy::exec::cluster_tests::deploy_execution_preserves_partial_effects_and_never_repairs_them \
    -- --ignored --exact --test-threads=1

exit "$failed"
