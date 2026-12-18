import { Schema } from "effect";
import { defineEvent } from "#/modules/inngest/define-event";

/** An Organization's Cluster may lack its Sealing Key: backfill it. Debounced per Organization, so a burst runs once. */
export const sealingKeyEnsureRequested = defineEvent({
  name: "sealing-key/ensure.requested",
  schema: Schema.Struct({ organizationId: Schema.NonEmptyString }),
});
