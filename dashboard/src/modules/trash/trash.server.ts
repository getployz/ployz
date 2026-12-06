import "@tanstack/react-start/server-only";
import type { MachineId, MachineTarget, Signed, TrashList } from "@ployz/sdk";
import { Effect } from "effect";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import type { Actor } from "#/modules/identity/actor";
import { refusalWords } from "#/modules/machines/server-web-traffic.server";
import { requireAccess } from "#/modules/organization/access.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSdkError, PloyzSession } from "#/modules/runtime/ployz.server";
import { Validation } from "#/server/public-error";

/** One Server's Trash as its page shows it: what it lists, or why it couldn't be read. */
export type ServerTrash =
  | { readonly kind: "listed"; readonly trash: TrashList }
  | { readonly kind: "unread"; readonly message: string };

/** The Server a name or ID picks and its Trash, or why there is none to show. */
export type FoundTrash =
  | { readonly kind: "listed"; readonly machine: MachineId; readonly name: string; readonly trash: TrashList }
  | { readonly kind: "unread"; readonly message: string }
  | { readonly kind: "missing" }
  | { readonly kind: "ambiguous"; readonly machines: readonly MachineId[] };

const refuse = (message: string) => new Validation({ message, userFacing: true });

/** An approval as its client sent it, a passkey's or a Device's. Only its shape is read here: the Server checks all of it. */
const approvalOf = (text: string) =>
  // SAFETY: only the shape is assumed; the SDK and the Server parse the approval in full and refuse one that doesn't check out.
  Effect.try({ try: () => JSON.parse(text) as Signed, catch: () => refuse("That approval didn't read. Try again.") });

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

/** `machineId`'s Trash, read from that Server when its page opens. A Server that can't say is shown as unread. */
export const listServerTrash = Effect.fn("Trash.list")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly machineId: MachineId },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  const session = yield* connected(organization.id);
  if (session === null) return { kind: "unread", message: SERVERS_UNANSWERED_MESSAGE } satisfies ServerTrash;
  return yield* readTrash(session, input.machineId);
}, Effect.scoped);

/** The Trash of the one Server whose name or ID is `server`, as the Cluster lists its Servers now. */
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

/**
 * Restore the entries `approval` names on `machineId`, failing with `refusal` of what the Servers answered. Cloud only
 * carries the approval: the Server restores an entry only when a passkey or Device it trusts signed that entry there.
 */
export const restoreTrashIn = <E>(organizationId: string, machineId: MachineId, approval: string, refusal: (error: PloyzSdkError) => E) =>
  Effect.flatMap(approvalOf(approval), (signed) => withSession(organizationId, (session) =>
    session.restoreTrash(machineId, signed).pipe(Effect.mapError(refusal))));

/** Empty exactly the entries `approval` names on `machineId`, which the Server checks against the key that signed it. */
export const emptyTrashIn = <E>(organizationId: string, machineId: MachineId, approval: string, refusal: (error: PloyzSdkError) => E) =>
  Effect.flatMap(approvalOf(approval), (signed) => withSession(organizationId, (session) =>
    session.emptyTrash(machineId, signed).pipe(Effect.mapError(refusal))));

const inWords = (error: PloyzSdkError) => refuse(refusalWords(error));

/** {@link restoreTrashIn} for the person on the Server's page, with their passkey's approval. */
export const restoreServerTrash = Effect.fn("Trash.restore")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly machineId: MachineId; readonly approval: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  return yield* restoreTrashIn(organization.id, input.machineId, input.approval, inWords);
});

/** {@link emptyTrashIn} for the person on the Server's page, with their passkey's approval. */
export const emptyServerTrash = Effect.fn("Trash.empty")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly machineId: MachineId; readonly approval: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  return yield* emptyTrashIn(organization.id, input.machineId, input.approval, inWords);
});
