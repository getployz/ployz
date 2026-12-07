import { Effect, Schema } from "effect";
import { decodeBody, missingRefusal, type CliRoutes } from "#/modules/commands/cli-call.server";
import { DeviceCopyInput, DeviceCopyQuery, keepDeviceCopy, readDeviceCopy } from "#/modules/sealing/recovery-copy.server";
import { cliRefusalResponse } from "#/server/public-error";

const NOT_YOURS = "Only a member's signed-in CLI keeps a copy, for its own Device. No changes made.";
const REFUSED = {
  not_yours: NOT_YOURS,
  other_key: "Your servers hold another Sealing Key. No changes made.",
  untrusted: "Your servers don't trust this Device with full access. No changes made.",
} as const;

/** The copy of the Organization's Sealing Key a Server sealed to this CLI's Device. */
export const recoveryCopyCliRoutes = {
  "POST recovery-copies": ({ caller, request }) =>
    Effect.gen(function* () {
      const input = yield* decodeBody(DeviceCopyInput, request, "A copy takes the Device's key, the Sealing public key and the sealed copy.");
      const kept = yield* keepDeviceCopy(caller, input);
      if (!kept.kept) return cliRefusalResponse({ code: "forbidden", message: REFUSED[kept.reason], details: null });
      return { holder_code: kept.code };
    }),
  "GET recovery-copies": ({ caller, request }) =>
    Effect.gen(function* () {
      const params = new URL(request.url).searchParams;
      const input = Schema.decodeUnknownOption(DeviceCopyQuery)({
        device: params.get("device"), sealing_public_key: params.get("sealing_public_key"),
      });
      if (input._tag === "None") {
        return cliRefusalResponse({ code: "invalid_argument", message: "Pass the Device's key and the Sealing public key.", details: null });
      }
      const held = yield* readDeviceCopy(caller, input.value);
      return held === null ? missingRefusal("This Device holds no copy of that key.") : { copy: held.copy };
    }),
} satisfies CliRoutes;
