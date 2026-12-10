#!/usr/bin/env bash
set -euo pipefail
repo_dir=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo_dir"
node_out=crates/ployz-sdk/ployz-sdk.node
# `eval` lets the addon dial unix sockets, for the agent eval's fake fleet. Images never set it.
features=${PLOYZ_SDK_FEATURES:-}

# Worktrees share built bindings through scripts/artifacts.py, keyed by the sources they come from, edits included.
# kache can't cover this: our crates' keys carry the checkout's absolute paths, so every new worktree recompiles them.
# Without git or python3 (the Docker image build) there is no key, so it always builds.
# Main and release CI build release, which images ship; a PR's CI and a local build only test against dev.
# Each is cached under its own profile, and a local run takes either.
release="features=$features profile=release"
extra=$release
profile=${PLOYZ_SDK_PROFILE:-$([ -n "${CI:-}" ] && echo release || echo dev)}
if [ "$profile" = dev ]; then
  extra="features=$features profile=dev"
fi
key=
if command -v python3 >/dev/null && git rev-parse --git-dir >/dev/null 2>&1; then
  key=$(python3 scripts/artifacts.py key sdk --extra "$extra")
fi

# SDK=stale lets an edit that leaves the SDK's interface alone run on main's build, stale but quick.
stale=
if [ "${SDK:-}" = stale ]; then
  stale="SDK=exact to build"
fi

fetch() { python3 scripts/artifacts.py fetch sdk "$@" crates/ployz-sdk; }
if [ -z "$key" ] || ! { fetch --extra "$release" || { [ "$extra" != "$release" ] && fetch --extra "$extra"; } ||
  { [ -n "$stale" ] && fetch --extra "$release" --stale-ok "$stale"; }; }; then
  # napi-derive writes each #[napi] item's TS declaration here; a fresh path makes napi-build re-emit them all.
  TYPE_DEF_TMP_PATH=$(mktemp)
  export TYPE_DEF_TMP_PATH
  trap 'rm -f "$TYPE_DEF_TMP_PATH"' EXIT
  # The config WASM depends on fewer crates than the addon, so an addon edit often leaves it current. It builds
  # beside the addon, in its own target directory so neither waits on the other's cargo lock.
  # A dev SDK takes the config WASM without the size optimizations, which cost minutes of fat LTO.
  wasm_extra=
  wasm_key=
  if [ -n "$key" ]; then
    if [ "$extra" != "$release" ]; then
      wasm_extra=profile=dev
    fi
    wasm_key=$(python3 scripts/artifacts.py key config-wasm --extra "$wasm_extra")
  fi
  mkdir -p crates/ployz-sdk/generated
  (
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}/config-wasm"
    if [ -n "$wasm_extra" ]; then
      export CARGO_PROFILE_CONFIG_WASM_OPT_LEVEL=1 CARGO_PROFILE_CONFIG_WASM_LTO=false CARGO_PROFILE_CONFIG_WASM_CODEGEN_UNITS=16
    fi
    fetch_wasm() { python3 scripts/artifacts.py fetch config-wasm "$@" crates/ployz-sdk; }
    if [ -z "$wasm_key" ]; then
      bash scripts/build-config-wasm.sh
    elif ! { fetch_wasm || { [ -n "$wasm_extra" ] && fetch_wasm --extra "$wasm_extra"; }; }; then
      python3 scripts/artifacts.py build bash scripts/build-config-wasm.sh
      python3 scripts/artifacts.py store config-wasm --extra "$wasm_extra" --expect "$wasm_key" crates/ployz-sdk
    fi
  ) &
  config_wasm=$!
  # Images ship this SDK, so they build release. A dev build only serves tests, so it skips release's optimizations.
  if [ -n "$key" ] && [ "$extra" != "$release" ]; then
    python3 scripts/artifacts.py build cargo build -p ployz-sdk --locked ${features:+--features "$features"}
    profile_dir=debug
  else
    cargo build -p ployz-sdk --release --locked ${features:+--features "$features"}
    profile_dir=release
  fi
  case "$(uname -s)" in
    Darwin) binding=${CARGO_TARGET_DIR:-target}/$profile_dir/libployz_sdk.dylib ;;
    Linux) binding=${CARGO_TARGET_DIR:-target}/$profile_dir/libployz_sdk.so ;;
    *) echo 'Cloud SDK build requires Linux or macOS' >&2; exit 1 ;;
  esac
  # Replace, don't overwrite: macOS caches the code signature per inode and SIGKILLs a stale one.
  rm -f "$node_out" && cp "$binding" "$node_out"
  "${CARGO_TARGET_DIR:-target}/$profile_dir/sdk-generated" crates/ployz-sdk/generated
  node crates/ployz-sdk/scripts/native-dts.mjs "$TYPE_DEF_TMP_PATH" crates/ployz-sdk/generated/native.d.ts
  wait "$config_wasm"
  if [ -n "$key" ]; then
    python3 scripts/artifacts.py store sdk --extra "$extra" --expect "$key" crates/ployz-sdk
  fi
fi
node crates/ployz-sdk/tests/config-contract.mjs
node --test crates/ployz-sdk/tests/node_logs.js crates/ployz-sdk/tests/node_connect.js crates/ployz-sdk/tests/node_authority.js crates/ployz-sdk/tests/node_boundary.js
