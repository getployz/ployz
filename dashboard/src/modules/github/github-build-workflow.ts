/** The build workflow's path in a repository, as GitHub names a run's workflow. */
export const GITHUB_BUILD_WORKFLOW_PATH = ".github/workflows/ployz-build.yml";

/**
 * The `getployz/build` commit every build runs, its action or its reusable workflow. A tag can move; a commit can't.
 * Each Server checks a rule build ran this commit's reusable workflow, so it is also ployz-core's `BUILDER_SHA`.
 */
export const GITHUB_BUILDER_COMMIT = "338f9275bb08e04068951e81ee81b2a82c383d5c";

/**
 * The workflow a repository under an automatic deploy rule runs. A push to any branch, not a tag, builds, and each
 * Server checks the branch against the rule. The run talks to the rule's Servers directly, with no Cloud in between:
 * `PLOYZ_CLUSTER`, a repository variable only its admins can set, names the Cluster and the Server it checks in with.
 * Setting `PLOYZ_BRANCH` skips pushes to other branches, and `PLOYZ_RUNNER` names the runner label the build runs on.
 */
export const GITHUB_RULE_WORKFLOW = `name: Ployz build
on:
  push:
    branches: ['**']
  workflow_dispatch:
permissions:
  contents: read
  id-token: write
jobs:
  build:
    if: github.event_name != 'push' || vars.PLOYZ_BRANCH == '' || github.ref_name == vars.PLOYZ_BRANCH
    uses: getployz/build/.github/workflows/build.yml@${GITHUB_BUILDER_COMMIT}
    with:
      cluster: \${{ vars.PLOYZ_CLUSTER }}
      runner: \${{ vars.PLOYZ_RUNNER || 'ubuntu-latest' }}
`;
