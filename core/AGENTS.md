# Core

Run project commands from `core/`.

## Recipes

- An `#[ignore = "informing"]` test runs only when its binary is listed in `scripts/run-layer3-tests.sh`.
- SDK payload types stale: `pnpm sdk` in `dashboard/` builds or fetches `crates/ployz-sdk/generated/` with the binding it matches. Nothing there is committed.
- Dashboard's native SDK after a Rust change: `scripts/build-cloud-sdk.sh`.
- Informing cluster suites need a testkit image of this checkout. `scripts/testkit-image.sh` builds it from `crates/ployz-testkit/Dockerfile` and pulls no testkit image. The first base build takes minutes, and later ones hit Docker's cache. `scripts/run-layer3-tests.sh` calls it. The host needs `br_netfilter` loaded (`sudo modprobe br_netfilter`): ployzd's bridge firewall needs its sysctls, and a node can't load a module. For one suite:
  `PLOYZ_TESTKIT_IMAGE=$(scripts/testkit-image.sh ployz-testkit-checkout:dev) cargo test -p ployz --test integration workflow_layer3:: -- --ignored --test-threads=1`.
- Dependencies or their features changed, or a new crate: run `scripts/dev-features.py`. It keeps `ployz-dev-features` listing what every crate's tests build with, so `cargo test -p` on one crate reuses what another built. A new crate takes `ployz-dev-features` as a dev-dependency, plus `ployz-core`'s `test-keypair` if it uses `ployz-core`.
