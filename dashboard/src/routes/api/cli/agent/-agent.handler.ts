import "@tanstack/react-start/server-only";
import { agentCloudCall } from "@ployz/sdk";
import { Effect, Result } from "effect";
import { type CloudCall, callCloud } from "#/modules/agent/call-cloud.server";
import { cliRefusalResponse } from "#/server/public-error";
import { resolveCaller } from "#/modules/identity/caller.server";
import { Validation } from "#/server/public-error";

/** `POST /api/cli/agent/ask`: an agent tool's Cloud read, answered as the Caller. */
export const handleAgentRequest = Effect.fn("Agent.handleCli")(function* (request: Request) {
  const caller = { ...yield* resolveCaller(request.headers), via: "agent" } as const;
  const body: unknown = yield* Effect.tryPromise({
    try: () => request.json(),
    catch: () => new Validation({ message: "Expected a JSON body.", userFacing: true }),
  });
  const given = yield* Effect.result(Effect.try({ try: (): CloudCall => agentCloudCall(body), catch: (error) => (error instanceof Error ? error.message : String(error)) }));
  if (Result.isFailure(given)) return cliRefusalResponse({ code: "invalid_argument", message: given.failure, details: null });
  const answer = yield* callCloud(caller, given.success);
  return answer.ok ? Response.json(answer.value, { headers: { "cache-control": "no-store" } }) : cliRefusalResponse(answer.refusal);
});
