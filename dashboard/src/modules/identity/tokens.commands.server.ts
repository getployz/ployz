import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { Uuid } from "#/lib/schema";
import { refused } from "#/lib/refusal";
import { defineCommand } from "#/modules/commands/define";
import { listCredentials, revokeCredential } from "#/modules/identity/organization-token.server";
import { retireServerAccess } from "#/modules/machines/server-access.server";

const Token = Schema.Struct({
  id: Schema.String,
  name: Schema.String,
  scope: Schema.String,
  owner: Schema.String,
  expires_at: Schema.String,
  expired: Schema.Boolean,
});

export const orgTokenLs = defineCommand({
  name: "org_token_ls",
  requires: "org:read",
  path: ["org", "token", "ls"],
  about: "List the Organization's Cloud tokens, CI keys' and agent logins', with each one's scope, owner and expiry. Owners and admins see every member's; others see their own",
  title: "List Cloud tokens",
  examples: ["ployz org token ls"],
  kind: "read",
  agents: false,
  openWorld: false,
  positional: [],
  input: Schema.Struct({}),
  output: Schema.Array(Token),
  render: "table",
  run: (caller) => listCredentials(caller).pipe(Effect.map(({ tokens }) => ({
    ok: true,
    output: tokens.map((token) => ({
      id: token.id,
      name: token.name,
      scope: token.scope,
      owner: token.owner.you ? "you" : token.owner.name || token.owner.email,
      expires_at: token.expires_at,
      expired: token.expired,
    })),
  }) as const)),
});

export const orgTokenRm = defineCommand({
  name: "org_token_rm",
  requires: "org:read",
  path: ["org", "token", "rm"],
  about: "Revoke a Cloud token by ID. Whatever uses it, a CI job or an agent, is cut off at once",
  title: "Revoke a Cloud token",
  examples: ["ployz org token rm 0b5d6c1e-1f0e-4a8e-9a43-3f4b7c2d9e10"],
  kind: "write",
  removes: true,
  // Once revoked, the same call finds no token and is refused.
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: ["token"],
  input: Schema.Struct({ token: Uuid.annotate({ description: "The token's ID, from ployz org token ls" }) }),
  output: Schema.Struct({ id: Schema.String, name: Schema.String }),
  render: "message",
  run: (caller, input) => Effect.gen(function* () {
    const token = (yield* listCredentials(caller)).tokens.find((row) => row.id === input.token);
    if (token === undefined) return refused("not_found", "No such token. Nothing changed.");
    yield* revokeCredential(caller, token.id);
    yield* retireServerAccess(token.id);
    return { ok: true, output: { id: token.id, name: token.name }, message: `Revoked ${token.name}.` } as const;
  }),
});
