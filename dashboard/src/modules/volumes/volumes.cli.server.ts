import { Effect } from "effect";
import { ResizeVolume } from "#/modules/operations/cli-wire";
import { resizeVolumeAs } from "#/modules/operations/operations.server";
import { decodeBody, type CliRoutes } from "#/modules/commands/cli-call.server";
import { cliRefusalResponse } from "#/server/public-error";

/** `ployz volume set --size` on a deployed Volume: set on the Server that writes it, then recorded in the Store. */
export const volumesCliRoutes = {
  "POST volumes/:id/resize": ({ caller, request, id }) =>
    Effect.gen(function* () {
      const body = yield* decodeBody(ResizeVolume, request, "A resize takes its environment and the size in bytes.");
      const resized = yield* resizeVolumeAs(caller, { volumeId: id ?? "", environment: body.environment, maximumBytes: body.maximum_bytes });
      return resized.ok ? resized.held : cliRefusalResponse(resized.refusal);
    }),
} satisfies CliRoutes;
