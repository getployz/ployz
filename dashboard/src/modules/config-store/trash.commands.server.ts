import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { defineCommand } from "#/modules/commands/define";
import { callStore, readStore } from "#/modules/config-store/config-store.server";
import { callerEnvironment, callerPermissions } from "#/modules/identity/actor";

const at = (unixSeconds: number) => new Date(unixSeconds * 1000).toISOString();

const placeOf = (project: string, environment: string | null) => environment === null ? project : `${project}/${environment}`;

const Entry = Schema.Struct({
  name: Schema.String,
  kind: Schema.Literals(["project", "environment"]),
  deleted_at: Schema.String,
  deletes_at: Schema.String,
  removing: Schema.Boolean,
});

export const trashLs = defineCommand({
  name: "trash_ls",
  requires: "project:read",
  path: ["trash", "ls"],
  about: "List the Projects and Environments in Trash, newest first, with when each was deleted and when Trash deletes it for good",
  title: "List Trash",
  examples: ["ployz trash ls"],
  kind: "read",
  agents: false,
  openWorld: false,
  positional: [],
  input: Schema.Struct({}),
  output: Schema.Array(Entry),
  render: "table",
  run: (caller) => readStore(caller.organization.id, { query: "trash" }).pipe(Effect.map(({ entries }) => ({
    ok: true,
    output: entries.map((entry) => ({
      name: placeOf(entry.project, entry.environment ?? null),
      kind: entry.environment == null ? "project" as const : "environment" as const,
      deleted_at: at(entry.deleted_at),
      deletes_at: at(entry.deletes_at),
      removing: entry.removing,
    })),
  }) as const)),
});

export const trashRestore = defineCommand({
  name: "trash_restore",
  requires: "changes:deploy",
  path: ["trash", "restore"],
  about: "Restore a Project, or one of its Environments, from Trash. Its configuration and history come back; deploy it to run its Services again",
  title: "Restore from Trash",
  examples: ["ployz trash restore shop", "ployz trash restore shop/staging"],
  kind: "write",
  removes: false,
  // Once restored, the same call finds nothing in Trash and is refused.
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: ["name"],
  input: Schema.Struct({
    name: Schema.NonEmptyString.check(Schema.isPattern(/^[^/]+(\/[^/]+)?$/u)).annotate({ description: "What to restore, as trash_ls names it: a Project, e.g. shop, or one of its Environments, e.g. shop/staging" }),
  }),
  output: Schema.Struct({ name: Schema.String }),
  render: "message",
  run: (caller, input) => Effect.gen(function* () {
    const [project = "", environment = null] = input.name.split("/");
    const written = yield* callStore(
      caller.organization.id,
      caller.userId,
      { operation: "write", command: { command: "cancel_removal", project, environment } },
      { approval: "not_required", permissions: callerPermissions(caller), environment: callerEnvironment(caller) },
    );
    if (!written.ok) return written;
    return { ok: true, output: { name: input.name }, message: `Restored ${input.name}. Deploy it to run its Services again.` } as const;
  }),
});
