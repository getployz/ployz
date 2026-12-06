import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { refused, SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { defineCommand } from "#/modules/commands/define";
import { readPendingJoins } from "#/modules/machines/add-server/passkey-join.server";
import { kindOf, PERSON_ONLY_REFUSAL } from "#/modules/policy/decide";

const Waiting = Schema.Struct({
  server: Schema.String,
  code: Schema.String,
  address: Schema.NullOr(Schema.String),
  expires_at: Schema.String,
  first_key: Schema.NullOr(Schema.Struct({ kind: Schema.Literals(["device", "passkey"]), code: Schema.String })),
});

export const serverJoins = defineCommand({
  name: "server_joins",
  requires: "servers:add",
  path: ["server", "joins"],
  about: "List the Servers waiting for a person to approve their join, with the code ployz device approve --join takes",
  title: "List Servers waiting to join",
  examples: ["ployz server joins"],
  kind: "read",
  agents: false,
  openWorld: false,
  positional: [],
  input: Schema.Struct({}),
  output: Schema.Array(Waiting),
  render: "table",
  run: (caller) => Effect.gen(function* () {
    if (kindOf(caller) !== "full") return refused("forbidden", PERSON_ONLY_REFUSAL);
    const read = yield* readPendingJoins(caller, caller.organization.id);
    if (read.kind === "unanswered") return refused("unavailable", SERVERS_UNANSWERED_MESSAGE);
    return {
      ok: true,
      output: read.joins.filter((join) => !join.cliApproving).map(({ join, code, expected }) => ({
        server: join.machine.name,
        code,
        address: join.machine.public_ip ?? null,
        expires_at: new Date(join.expires_at).toISOString(),
        first_key: expected === null ? null : { kind: expected.kind, code: expected.code },
      })),
    } as const;
  }),
});
