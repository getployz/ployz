import "@tanstack/react-start/server-only";
import type { VolumeRestored } from "@ployz/sdk";
import { Effect } from "effect";
import { storeSystem } from "#/modules/config-store/config-store.server";
import { requireOwner, type RunContext } from "#/modules/volume-run/volume-run.rows.server";

/** Tell the Store a restore made the copy carrying `origin` the writer, so a Volume a Forget made new takes back the birth its data carries. */
export const recordRestoredOrigin = Effect.fn("VolumeRun.recordRestoredOrigin")(function* (ctx: RunContext, inngestRunId: string, origin: VolumeRestored["origin"]) {
  yield* requireOwner(ctx.id, inngestRunId);
  yield* storeSystem(ctx.organizationId, { event: "volume_restored", environment: ctx.environmentId, volume: ctx.volumeId, origin });
});
