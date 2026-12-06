import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { refusal, refused, StoreRefused } from "#/lib/refusal";
import { defineCommand } from "#/modules/commands/define";
import { OPERATIONS } from "#/modules/operations/operations";
import { refusalFor } from "#/modules/organization/permissions";
import { PRIVATE_ACCESS_WANTS, routerCount } from "#/modules/private-access/private-access";
import { setPrivateAccess } from "#/modules/private-access/private-access.server";

const use = OPERATIONS["private_access.use"];

const ON_ELSEWHERE = "Turning Private Access on takes a Tailscale auth key: run `ployz private-access on --auth-key-stdin`, or connect it in Ployz Cloud under Servers, Private networking.";

export const privateAccessUse = defineCommand({
  name: "private_access_use",
  requires: use.requires,
  path: ["cluster", "private-access"],
  about: `Turn Private Access off: every Server stops its router, so your tailnet no longer reaches private addresses. ${ON_ELSEWHERE}`,
  title: "Turn Private Access off",
  examples: ["ployz cluster private-access off"],
  kind: "write",
  removes: true,
  idempotent: true,
  gate: {
    gate: "ask",
    asked: (caller, input) => input.to === "on"
      ? Effect.fail(new StoreRefused(refusal("failed_precondition", ON_ELSEWHERE)))
      : Effect.succeed({
        subject: `cluster:${caller.organization.id}`,
        action: "private_access.use",
        verb: "set_private_access",
        name: "off",
        preview: { to: "off" },
        effects: [],
        alwaysAsks: true,
      } as const),
  },
  agents: true,
  openWorld: false,
  positional: ["to"],
  input: Schema.Struct({ to: Schema.Literals(PRIVATE_ACCESS_WANTS).annotate({ description: "off. Turning it on is refused here; it takes an auth key" }) }),
  output: Schema.Struct({
    to: Schema.Literal("off"),
    routers: Schema.Int.annotate({ description: "Servers that answered and still run a router" }),
    failures: Schema.Array(Schema.Struct({ server: Schema.String, message: Schema.String })),
  }),
  render: "message",
  run: (caller) => caller.support !== null
    ? Effect.succeed(refused("forbidden", refusalFor(use.requires)))
    : setPrivateAccess(caller.organization.id, null).pipe(
      Effect.map((changed) => {
        const failures = changed.failures.map(({ name, message }) => ({ server: name, message }));
        const [first] = failures;
        return {
          ok: true,
          output: { to: "off", routers: routerCount(changed.servers), failures },
          message: first === undefined
            ? "Turned Private Access off."
            : `Turned Private Access off, but ${failures.map(({ server }) => server).join(", ")} didn't turn it off: ${first.message}`,
        } as const;
      }),
      Effect.catchTag("Validation", (problem) => Effect.succeed(refused("unavailable", problem.message))),
    ),
});
