import "@tanstack/react-start/server-only";
import type { TrashEmptied, TrashList, TrashRestores } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import { refusal, refused, type StoreRefusal, StoreRefused } from "#/lib/refusal";
import { rustMachineIdSchema } from "#/lib/schema";
import { defineCommand } from "#/modules/commands/define";
import type { Caller } from "#/modules/identity/actor";
import { refusalWords } from "#/modules/machines/server-web-traffic.server";
import { kindOf, PERSON_ONLY_REFUSAL } from "#/modules/policy/decide";
import { type PloyzSdkError, rpcErrorCode } from "#/modules/runtime/ployz.server";
import { readClusterSealingToSeal } from "#/modules/sealing/cluster-sealing.server";
import { emptyTrashIn, findServerTrash, restoreTrashIn, restoreTrashIntoIn } from "#/modules/trash/trash.server";
import { Validation } from "#/server/public-error";

const answer = <T>() => Schema.declare<T>((value): value is T => typeof value === "object" && value !== null);

const Listed = Schema.Struct({
  server: Schema.String,
  machine: rustMachineIdSchema,
  cluster: Schema.NullOr(Schema.String),
  trash: answer<TrashList>(),
});

export const serverTrashLs = defineCommand({
  name: "server_trash_ls",
  requires: "servers:read",
  path: ["volume", "trash", "ls"],
  about: "List the deleted Volume data a Server keeps for 7 days, with what an approval of its entries names",
  title: "List a Server's Trash",
  examples: ["ployz volume trash ls --server web-1"],
  kind: "read",
  agents: false,
  openWorld: false,
  positional: ["server"],
  input: Schema.Struct({ server: Schema.NonEmptyString.annotate({ description: "The Server's name or ID, from ployz server ls" }) }),
  output: Listed,
  render: "record",
  run: (caller, input) => Effect.gen(function* () {
    const found = yield* findServerTrash(caller.organization.id, input.server);
    switch (found.kind) {
      case "unread": return refused("unavailable", found.message);
      case "missing": return refused("not_found", `No Server named ${input.server}.`);
      case "ambiguous": return refused("ambiguous", `${found.machines.length} Servers are named ${input.server}. Name one by its ID: ${found.machines.join(", ")}.`);
      case "listed": {
        const sealing = yield* readClusterSealingToSeal(caller.organization.id);
        const cluster = sealing.state === "ready" ? sealing.publicKey : null;
        return { ok: true, output: { server: found.name, machine: found.machine, cluster, trash: found.trash } } as const;
      }
    }
  }),
});

const Approved = Schema.Struct({
  machine: rustMachineIdSchema.annotate({ description: "The Server's ID, from server_trash_ls" }),
  approval: Schema.String.check(Schema.isMaxLength(64_000)).annotate({ description: "This computer's Device approval of the entries, as JSON" }),
});

const serversRefused = (error: PloyzSdkError) => new StoreRefused(refusal(rpcErrorCode(error) ?? "unavailable", refusalWords(error)));
const serversConflict = (message: string) => new StoreRefused(refusal("conflict", message));
const storeRefused = (error: StoreRefusal) => new StoreRefused(error);

const answered = <A, E, R>(caller: Caller, work: Effect.Effect<A, E | Validation, R>) => {
  if (kindOf(caller) !== "full") return Effect.succeed(refused("forbidden", PERSON_ONLY_REFUSAL));
  return work.pipe(
    Effect.map((output) => ({ ok: true, output }) as const),
    Effect.catchIf((failure) => failure instanceof Validation, (unanswered) => Effect.succeed(refused("unavailable", unanswered.message))),
  );
};

export const serverTrashRestore = defineCommand({
  name: "server_trash_restore",
  requires: "servers:operate",
  path: ["volume", "trash", "restore"],
  about: "Put back the entries of a Server's Trash this computer's Device approved",
  title: "Restore from a Server's Trash",
  examples: ["ployz volume trash restore ID --server web-1"],
  kind: "write",
  removes: false,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: [],
  input: Approved,
  output: answer<TrashRestores>(),
  render: "record",
  run: (caller, input) => answered(caller, restoreTrashIn(caller.organization.id, input.machine, input.approval, serversRefused, serversConflict)),
});

const RestoreIntoInput = Schema.Struct({
  machine: rustMachineIdSchema.annotate({ description: "The Server's ID, from server_trash_ls" }),
  project: Schema.NonEmptyString.annotate({ description: "The target Project's name" }),
  environment: Schema.NonEmptyString.annotate({ description: "The target Environment's name" }),
  bound: Schema.Int.check(Schema.isGreaterThanOrEqualTo(1)).annotate({ description: "The Volume size limit in bytes" }),
  approval: Schema.String.check(Schema.isMaxLength(64_000)).annotate({ description: "The signed TrashIntoApproval, as JSON" }),
});

const RestoredIntoOutput = Schema.Struct({
  restored: Schema.Struct({
    id: Schema.String,
    into: Schema.String,
    origin: Schema.String,
  }),
});

export const serverTrashRestoreInto = defineCommand({
  name: "server_trash_restore_into",
  requires: "servers:operate",
  path: ["volume", "trash", "restore-into"],
  about: "Restore a Server's Trash entry into a new Volume in a live Environment",
  title: "Restore Trash into an Environment",
  examples: ["ployz volume trash restore ID --server web-1 --into data-restored --project app --env production"],
  kind: "write",
  removes: false,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: [],
  input: RestoreIntoInput,
  output: RestoredIntoOutput,
  render: "record",
  run: (caller, input) =>
    answered(
      caller,
      restoreTrashIntoIn(
        caller.organization.id,
        {
          environment: { project: input.project, environment: input.environment },
          machine: input.machine,
          bound: input.bound,
          approval: input.approval,
        },
        serversRefused,
        storeRefused,
      ).pipe(Effect.map((restored) => ({ restored }))),
    ),
});

export const serverTrashEmpty = defineCommand({
  name: "server_trash_empty",
  requires: "servers:operate",
  path: ["volume", "trash", "empty"],
  about: "Delete for good the entries of a Server's Trash this computer's Device approved",
  title: "Empty a Server's Trash",
  examples: ["ployz volume trash empty --server web-1"],
  kind: "write",
  removes: true,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: [],
  input: Approved,
  output: answer<TrashEmptied>(),
  render: "record",
  run: (caller, input) => answered(caller, emptyTrashIn(caller.organization.id, input.machine, input.approval, serversRefused)),
});
