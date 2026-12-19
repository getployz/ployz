#!/usr/bin/env bash
# Moves every pin of the getployz/build commit to <commit>: BUILDER_SHA, Cloud's rule workflow
# template, this repository's own build workflow, the tests that pin it and the docs that print
# it. Then checks the new commit installs a signed getployz/ployz release, and fails, with the
# edits left for `git checkout`, when it does not.

set -euo pipefail

new=${1:-}
[[ $new =~ ^[0-9a-f]{40}$ ]] || {
    echo "usage: $0 <full getployz/build commit>" >&2
    exit 1
}

repo=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$repo"
old=$(sed -n 's/^pub const BUILDER_SHA: &str = "\([0-9a-f]\{40\}\)";$/\1/p' core/crates/ployz-authority/src/authority/rule.rs)
[ -n "$old" ] || {
    echo "no BUILDER_SHA in core/crates/ployz-authority/src/authority/rule.rs" >&2
    exit 1
}

rule=core/crates/ployz-authority/src/authority/rule.rs
sed -i "s/^pub const BUILDER_SHA: &str = \"$old\";\$/pub const BUILDER_SHA: \&str = \"$new\";/" "$rule"
git grep -lz "$old" -- . ":!$rule" ':!core/crates/ployz-authority/src/authority/rule_tests.rs' |
    xargs -0 -r sed -i "s/$old/$new/g"
grep -qF "\"$old\"," "$rule" || {
    echo "add $old to RETIRED_BUILDERS in $rule if its workflow installs no Ployz release" >&2
}
git grep -n "$new" -- .
bash core/scripts/check-builder-pin.sh
