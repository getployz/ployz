import { Schema } from "effect";
import { defineEvent } from "#/modules/inngest/define-event";

/** An incident row just opened. Keyed by the row, so a producer that sends it twice mails once. */
export const notificationOpened = defineEvent({
  name: "notification/opened",
  schema: Schema.Struct({ notificationId: Schema.String }),
  id: ({ notificationId }) => `notification-opened-${notificationId}`,
});
