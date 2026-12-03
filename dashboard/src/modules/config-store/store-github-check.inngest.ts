import { type EffectRunner, runInngestEffect } from "#/modules/inngest/run.server";
import type { PloyzInngest } from "#/modules/inngest/client";
import type { StoreServices } from "#/modules/config-store/store-deployment.server";
import { checkGithubBuildAgain, GITHUB_CHECK_AGAIN, GITHUB_CHECK_LOOKS } from "#/modules/config-store/store-github-builds.server";
import { githubBuildCheckDue } from "#/modules/github/github.events";

/** A build reported Built while no Server that can check its image answered: look again until one does or its token runs out. */
export const createCheckGithubBuild = (inngest: PloyzInngest, runEffect: EffectRunner<StoreServices> = runInngestEffect) =>
  inngest.createFunction(
    { id: "check-github-build", retries: 3, triggers: [{ event: githubBuildCheckDue.name }] },
    async ({ event, step }) => {
      const { organizationId, build, attempt, runId } = event.data;
      for (let look = 0; look < GITHUB_CHECK_LOOKS; look += 1) {
        await step.sleep(`wait-${look}`, GITHUB_CHECK_AGAIN);
        const checked = await step.run(`check-${look}`, () => runEffect(checkGithubBuildAgain(organizationId, build, attempt, runId)));
        if (checked === "done") return { looks: look + 1 };
      }
      return { looks: GITHUB_CHECK_LOOKS };
    },
  );
