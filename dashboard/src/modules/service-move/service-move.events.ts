import { Schema } from "effect";
import { defineEvent } from "#/modules/inngest/define-event";

export const serviceMoveRequested = defineEvent({
  name: "service/move.requested",
  schema: Schema.Struct({ attemptId: Schema.String.check(Schema.isUUID()), organizationId: Schema.String.check(Schema.isNonEmpty()) }),
  id: ({ attemptId }) => `service-move-${attemptId}`,
});

export type ServiceMoveRequestedEventData = typeof serviceMoveRequested.schema.Type;
