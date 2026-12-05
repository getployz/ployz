import { and, eq } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { Uuid } from "#/lib/schema";
import { TOKEN_KINDS } from "#/modules/identity/actor";
import { requireClaimed } from "#/modules/sandbox/claim-required.server";
import { ciEnvironment, createOrganizationToken, listCredentials, revokeCredential } from "#/modules/identity/organization-token.server";
import { pendingServerRevocations, retireServerAccess } from "#/modules/machines/server-access.server";
import { decodeBody, personOnly, type CliRoutes } from "#/modules/commands/cli-call.server";
import { organizationToken } from "#/modules/identity/tables";
import { Database } from "#/server/database.server";
import { cliRefusalResponse, NotFound, Validation } from "#/server/public-error";

const NewToken = Schema.Struct({
  name: Schema.Trim.check(Schema.isMinLength(1), Schema.isMaxLength(64)),
  expires_in_days: Schema.Int.check(Schema.isBetween({ minimum: 1, maximum: 365 })),
  kind: Schema.optional(Schema.Literals(TOKEN_KINDS)),
  /** A CI key's: the SHA-256, in hex, of the token the key derives. */
  secret_hash: Schema.optional(Schema.String.check(Schema.isPattern(/^[0-9a-f]{64}$/))),
  environment_id: Schema.optional(Uuid),
});

const NewTokenName = Schema.Struct({ name: NewToken.fields.name });

/** Rerunning a revoke on a credential already gone retries the Clears its Servers haven't confirmed. */
const pendingRevocation = Effect.fn("Cli.pendingRevocation")(function* (organizationId: string, id: string, missing: NotFound) {
  const pending = (yield* pendingServerRevocations(organizationId)).find((entry) => entry.id === id);
  if (pending === undefined) return yield* missing;
  return { id, kind: pending.kind };
});

const agentLogin = Effect.fn("Cli.agentLogin")(function* (organizationId: string, id: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ kind: organizationToken.kind }).from(organizationToken)
    .where(and(eq(organizationToken.id, id), eq(organizationToken.organizationId, organizationId))).limit(1);
  return row?.kind === "agent";
}, Effect.orDie);

/** Cloud tokens (CI keys' and agent logins'), and the signed-in devices that act as one Caller. */
export const tokensCliRoutes = {
  "GET tokens": ({ caller }) =>
    Effect.gen(function* () {
      return {
        ...(yield* listCredentials(caller)),
        revoking: yield* pendingServerRevocations(caller.organization.id),
      };
    }),
  "POST tokens": ({ caller, request }) =>
    Effect.gen(function* () {
      if (caller.credential.kind !== "session") {
        return yield* requireClaimed(caller.organization.id, "mint_token").pipe(
          Effect.as(personOnly(caller, "Only a signed-in person can make tokens. No changes made.")),
          Effect.catchTag("StoreRefused", (refused) => Effect.succeed(cliRefusalResponse(refused.refusal))),
        );
      }
      // The CLI checks the rest before it asks, so a bad name is the one a person can send; it is named alone.
      yield* decodeBody(NewTokenName, request.clone(), "A token's name is 1 to 64 characters. No changes made.");
      const input = yield* decodeBody(NewToken, request,
        "A token expires in 1 to 365 days, and its kind is cli or agent. No changes made.");
      const environment = input.environment_id === undefined ? undefined : yield* ciEnvironment(caller, input.environment_id);
      return yield* createOrganizationToken(caller, {
        name: input.name,
        expiresInDays: input.expires_in_days,
        kind: input.kind ?? "cli",
        secretHash: input.secret_hash,
        environment,
      }).pipe(
        Effect.map((token) => ({ token })),
        Effect.catchTag("StoreRefused", (refused) => Effect.succeed(cliRefusalResponse(refused.refusal))),
      );
    }),
  "DELETE tokens/:id": ({ caller, id }) =>
    Effect.gen(function* () {
      const refused = personOnly(caller, "Only a signed-in person can revoke tokens; revoke it under Organization → Tokens. No changes made.");
      if (refused !== null) return refused;
      if (!Schema.is(Uuid)(id)) return yield* new NotFound({ message: "No such token or signed-in device." });
      if (caller.via === "agent" && !(yield* agentLogin(caller.organization.id, id))) {
        return cliRefusalResponse({ code: "forbidden", message: "An agent revokes only agent logins; revoke the rest under Organization → Tokens. No changes made.", details: null });
      }
      const removed = yield* revokeCredential(caller, id).pipe(
        Effect.catchTag("NotFound", (missing) => pendingRevocation(caller.organization.id, id, missing)),
      );
      return { removed, servers: yield* retireServerAccess(id) };
    }),
  "POST logout": ({ caller }) =>
    Effect.gen(function* () {
      if (caller.credential.kind !== "session") {
        return yield* new Validation({ message: "A token isn't signed in; revoke it under Organization → Tokens.", userFacing: true });
      }
      yield* revokeCredential(caller, caller.credential.id);
      return { signed_out: { id: caller.credential.id }, servers: yield* retireServerAccess(caller.credential.id) };
    }),
} satisfies CliRoutes;
