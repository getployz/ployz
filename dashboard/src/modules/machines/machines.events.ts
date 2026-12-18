import { Schema } from "effect";
import { defineEvent } from "#/modules/inngest/define-event";

/** A member left an Organization (when the request named it): their devices' holders on its Servers go now. */
export const serverAccessRetireRequested = defineEvent({
  name: "server-access/retire.requested",
  schema: Schema.Struct({}),
});
