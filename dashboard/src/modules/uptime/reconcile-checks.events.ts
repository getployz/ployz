import { Schema } from "effect";
import { defineEvent } from "#/modules/inngest/define-event";

/** An Organization's uptime checks are due to be matched with what its Servers run. */
export const uptimeReconcileRequested = defineEvent({
  name: "uptime/reconcile.requested",
  schema: Schema.Struct({ organizationId: Schema.NonEmptyString }),
});
