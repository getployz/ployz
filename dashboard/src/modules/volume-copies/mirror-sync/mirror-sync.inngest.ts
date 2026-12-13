import type { PloyzInngest } from "#/modules/inngest/client";
import { runInngestEffect } from "#/modules/inngest/run.server";
import { refreshMirrors } from "#/modules/volume-copies/mirror-sync/mirror-sync.round.server";
import { organizationsWithMachines } from "#/modules/volume-run/volume-run.orphans.server";

/** The cron's cadence: a mirror round every 15 minutes. */
const MIRROR_ROUND_MINUTES = 15;

/** Every `MIRROR_ROUND_MINUTES` each organization's mirrors refresh, and a primary that came back is demoted to a detached copy. */
export const createRefreshVolumeMirrors = (inngest: PloyzInngest) =>
  inngest.createFunction(
    { id: "refresh-volume-mirrors", retries: 1, triggers: [{ cron: `*/${MIRROR_ROUND_MINUTES} * * * *` }], concurrency: [{ limit: 1 }] },
    async ({ step }) => {
      const organizations = await step.run("list-organizations", () => runInngestEffect(organizationsWithMachines()));
      let synced = 0;
      for (const organizationId of organizations) {
        synced += (await step.run(`refresh-${organizationId}`, () => runInngestEffect(refreshMirrors(organizationId, null)))).length;
      }
      return { synced };
    },
  );
