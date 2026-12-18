import "@tanstack/react-start/server-only";
import type { MachineId, MachineTarget, Signed, TrashList, UnreadableTrash } from "@ployz/sdk";
import { eq } from "drizzle-orm";
import { Effect, Option, Schema } from "effect";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import type { Actor } from "#/modules/identity/actor";
import { refusalWords } from "#/modules/runtime/ployz.server";
import { requireAccess } from "#/modules/organization/access.server";
import { requirements } from "#/modules/runtime/daemon-compat";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSdkError, PloyzSession } from "#/modules/runtime/ployz.server";
import { environmentPlace } from "#/modules/environment-places/tables";
import { Database } from "#/server/database.server";
import { Conflict, Validation } from "#/server/public-error";
import { classifyTrashEntry, type EnrichedTrashEntry, guardRestoreEntryMessage, type TrashOwnershipContext } from "./trash-owner";

/** One Server's Trash as its page shows it: what it lists, or why it couldn't be read. */
export type ServerTrash =
  | {
      readonly kind: "listed";
      readonly entries: readonly EnrichedTrashEntry[];
      readonly unreadable: readonly UnreadableTrash[];
      readonly canRestoreInto: boolean;
    }
  | { readonly kind: "unread"; readonly message: string };

export type UnreadableServerTrash = {
  readonly id: string;
  readonly name: string;
  readonly message: string;
};

/** Every Server's Trash across an Organization. */
export type OrganizationTrash = {
  readonly entries: readonly EnrichedTrashEntry[];
  readonly unreadableServers: readonly UnreadableServerTrash[];
};

export type FoundTrash =
  | { readonly kind: "listed"; readonly machine: MachineId; readonly name: string; readonly trash: TrashList }
  | { readonly kind: "unread"; readonly message: string }
  | { readonly kind: "missing" }
  | { readonly kind: "ambiguous"; readonly machines: readonly MachineId[] };

const refuse = (message: string) => new Validation({ message, userFacing: true });
const conflict = (message: string) => new Conflict({ message, userFacing: true });

const approvalOf = (text: string) =>
  // SAFETY: only the shape is assumed; the SDK and the Server parse the approval in full and refuse one that doesn't check out.
  Effect.try({ try: () => JSON.parse(text) as Signed, catch: () => refuse("That approval didn't read. Try again.") });

const ApprovalIdsBody = Schema.Struct({
  ids: Schema.Array(Schema.String),
});

const approvalIdsOf = (signed: Signed) =>
  Effect.try({
    try: () => Schema.decodeUnknownOption(ApprovalIdsBody)(JSON.parse(signed.body)),
    catch: () => refuse("That approval didn't read. Try again."),
  }).pipe(
    Effect.flatMap((decoded) =>
      Option.isSome(decoded) ? Effect.succeed(decoded.value.ids) : Effect.fail(refuse("That approval didn't read. Try again.")),
    ),
  );

const NO_ENTRIES: readonly EnrichedTrashEntry[] = [];

const connected = Effect.fn("Trash.session")(function* (organizationId: string) {
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  return opened.status === "connected" ? opened.connected : null;
});

const withSession = <A, E, R>(organizationId: string, work: (session: PloyzSession) => Effect.Effect<A, E, R>) =>
  Effect.gen(function* () {
    const session = yield* connected(organizationId);
    if (session === null) return yield* refuse(SERVERS_UNANSWERED_MESSAGE);
    return yield* work(session);
  }).pipe(Effect.scoped);

const readTrash = (session: PloyzSession, machine: MachineTarget) => session.listTrash(machine).pipe(
  Effect.map((trash) => ({ kind: "listed", trash }) as const),
  Effect.catch((error) => Effect.succeed({ kind: "unread", message: refusalWords(error) } as const)),
);

const supportsRestoreInto = (capabilities: readonly string[] | undefined) =>
  capabilities !== undefined && capabilities.includes(requirements.trashRestoreInto.capability);

/** Each Namespace's Environment, as Cloud last knew it; which Volumes it holds and what is in Org Trash, Cloud no longer knows. */
export const loadOwnershipContext = Effect.fn("Trash.ownership")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const namespaces = yield* drizzle.select({ namespace: environmentPlace.namespace, project: environmentPlace.project, environment: environmentPlace.environment })
    .from(environmentPlace).where(eq(environmentPlace.organizationId, organizationId));
  return { namespaces, trashed: [], volumesByNamespace: new Map() } satisfies TrashOwnershipContext;
});

function enrichEntries(
  trash: TrashList,
  server: { readonly id: MachineId; readonly name: string; readonly canRestoreInto: boolean },
  ownership: TrashOwnershipContext,
): readonly EnrichedTrashEntry[] {
  return trash.entries.map((entry) => ({
    entry,
    server,
    owner: classifyTrashEntry(entry, ownership),
  }));
}

/** `machineId`'s Trash, read from that Server when its page opens. */
export const listServerTrash = Effect.fn("Trash.list")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly machineId: MachineId },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  const session = yield* connected(organization.id);
  if (session === null) return { kind: "unread", message: SERVERS_UNANSWERED_MESSAGE } satisfies ServerTrash;
  const [trash, listed, ownership] = yield* Effect.all([
    readTrash(session, input.machineId),
    session.listMachines().pipe(Effect.orElseSucceed(() => ({ machines: [] }))),
    loadOwnershipContext(organization.id),
  ]);
  if (trash.kind === "unread") return trash satisfies ServerTrash;
  const matched = listed.machines.find(({ machine }) => machine.id === input.machineId)?.machine;
  const canRestoreInto = supportsRestoreInto(matched?.runtime.capabilities);
  const server = { id: input.machineId, name: matched?.name ?? input.machineId, canRestoreInto };
  return {
    kind: "listed",
    entries: enrichEntries(trash.trash, server, ownership),
    unreadable: trash.trash.unreadable,
    canRestoreInto,
  } satisfies ServerTrash;
}, Effect.scoped);

/** Every Server's Trash in the Organization, classified against Config Store ownership. */
export const listOrganizationTrash = Effect.fn("Trash.listOrganization")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  const session = yield* connected(organization.id);
  if (session === null) {
    return {
      entries: [],
      unreadableServers: [{ id: "cluster", name: "Your servers", message: SERVERS_UNANSWERED_MESSAGE }],
    } satisfies OrganizationTrash;
  }
  const [listed, ownership] = yield* Effect.all([
    session.listMachines().pipe(Effect.result),
    loadOwnershipContext(organization.id),
  ]);
  if (listed._tag === "Failure") {
    return {
      entries: [],
      unreadableServers: [{ id: "cluster", name: "Your servers", message: refusalWords(listed.failure) }],
    } satisfies OrganizationTrash;
  }
  const results = yield* Effect.forEach(
    listed.success.machines,
    ({ machine, membership }) => {
      if (membership === "down") {
        return Effect.succeed({
          entries: NO_ENTRIES,
          unreadable: { id: machine.id, name: machine.name, message: "Offline." } satisfies UnreadableServerTrash,
        });
      }
      return readTrash(session, machine.id).pipe(
        Effect.map((trash) => {
          if (trash.kind === "unread") {
            return {
              entries: NO_ENTRIES,
              unreadable: { id: machine.id, name: machine.name, message: trash.message } satisfies UnreadableServerTrash,
            };
          }
          const server = {
            id: machine.id,
            name: machine.name,
            canRestoreInto: supportsRestoreInto(machine.runtime.capabilities),
          };
          return {
            entries: enrichEntries(trash.trash, server, ownership),
            unreadable: null,
          };
        }),
      );
    },
    { concurrency: 4 },
  );
  const entries = results.flatMap((result) => result.entries).sort((a, b) => b.entry.trashed_at - a.entry.trashed_at);
  const unreadableServers: UnreadableServerTrash[] = results.flatMap((result) => result.unreadable === null ? [] : [result.unreadable]);
  return { entries, unreadableServers } satisfies OrganizationTrash;
}, Effect.scoped);

export const findServerTrash = Effect.fn("Trash.find")(function* (organizationId: string, server: string) {
  const session = yield* connected(organizationId);
  if (session === null) return { kind: "unread", message: SERVERS_UNANSWERED_MESSAGE } satisfies FoundTrash;
  const listed = yield* session.listMachines().pipe(Effect.result);
  if (listed._tag === "Failure") return { kind: "unread", message: refusalWords(listed.failure) } satisfies FoundTrash;
  const named = listed.success.machines.filter(({ machine }) => machine.name === server || machine.id === server);
  const [only] = named;
  if (only === undefined) return { kind: "missing" } satisfies FoundTrash;
  if (named.length > 1) return { kind: "ambiguous", machines: named.map(({ machine }) => machine.id) } satisfies FoundTrash;
  const trash = yield* readTrash(session, only.machine.id);
  if (trash.kind === "unread") return trash satisfies FoundTrash;
  return { kind: "listed", machine: only.machine.id, name: only.machine.name, trash: trash.trash } satisfies FoundTrash;
}, Effect.scoped);

export const restoreTrashIn = <E, C = E>(
  organizationId: string,
  machineId: MachineId,
  approval: string,
  refusal: (error: PloyzSdkError) => E,
  onConflict: (message: string) => C,
) =>
  Effect.gen(function* () {
    const signed = yield* approvalOf(approval);
    const ids = yield* approvalIdsOf(signed);
    return yield* withSession(organizationId, (session) =>
      Effect.gen(function* () {
        const [trash, ownership] = yield* Effect.all([
          session.listTrash(machineId).pipe(Effect.mapError(refusal)),
          loadOwnershipContext(organizationId),
        ]);
        for (const id of ids) {
          const entry = trash.entries.find((candidate) => candidate.id === id);
          if (entry === undefined) continue;
          const reason = guardRestoreEntryMessage(entry.name, classifyTrashEntry(entry, ownership));
          if (reason !== null) return yield* Effect.fail(onConflict(reason));
        }
        return yield* session.restoreTrash(machineId, signed).pipe(Effect.mapError(refusal));
      }),
    );
  });

export const emptyTrashIn = <E>(organizationId: string, machineId: MachineId, approval: string, refusal: (error: PloyzSdkError) => E) =>
  Effect.flatMap(approvalOf(approval), (signed) => withSession(organizationId, (session) =>
    session.emptyTrash(machineId, signed).pipe(Effect.mapError(refusal))));

const inWords = (error: PloyzSdkError) => refuse(refusalWords(error));

export const restoreServerTrash = Effect.fn("Trash.restore")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly machineId: MachineId; readonly approval: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  return yield* restoreTrashIn(organization.id, input.machineId, input.approval, inWords, conflict);
});

export const emptyServerTrash = Effect.fn("Trash.empty")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly machineId: MachineId; readonly approval: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  return yield* emptyTrashIn(organization.id, input.machineId, input.approval, inWords);
});
