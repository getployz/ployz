import "@tanstack/react-start/server-only";
import { placeOf } from "@ployz/sdk/config";
import { type Duration, Effect, Option } from "effect";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { parseNamespace } from "#/modules/drafts/drafts.server";
import type { Actor, AgentCaller } from "#/modules/identity/actor";
import { requireAccess, requireAccessById } from "#/modules/organization/access.server";
import { landsIn } from "#/modules/policy/decide";
import { ServerLacks } from "#/modules/runtime/daemon-compat";
import { finishedAloneWithin, OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { type PloyzSdkError, type PloyzSession, rpcErrorCode, rpcErrorMessage, type ServiceCopies, sdkFailureMessage } from "#/modules/runtime/ployz.server";
import { Conflict, NotFound, Unavailable, Validation } from "#/server/public-error";

export type ServiceAction = "restart" | "stop" | "start";

/** What the Servers did, each copy by its Server's name. `unanswered` Servers were off or unreachable, so nothing changed there. */
export type ServiceControlled = {
  readonly done: ReadonlyArray<string>;
  readonly failed: ReadonlyArray<{ readonly server: string; readonly reason: string }>;
  /** Copies a restart left alone because one before them didn't come back. */
  readonly untouched: ReadonlyArray<string>;
  readonly unanswered: ReadonlyArray<string>;
};

/** `finished` is false when the Servers were still at it once the caller had waited long enough; they carry on. */
export type ServiceControl = { readonly finished: false } | ({ readonly finished: true } & ServiceControlled);

type Asked = { readonly namespace: string; readonly service: string; readonly action: ServiceAction };
type Copy = ServiceCopies["copies"][number];
type CopySession = Pick<PloyzSession, "observeService" | "stopContainer" | "startContainer" | "restartContainer">;

const reasonOf = (error: PloyzSdkError, server: string) =>
  error instanceof ServerLacks ? `${server} needs a newer Ployz` : rpcErrorMessage(error) ?? sdkFailureMessage(error);

const ended = (how: "serving" | "unconfirmed" | "unhealthy") => how === "serving" ? null
  : how === "unhealthy" ? "started, but failed its healthcheck."
    : "started, but isn't confirmed to get requests.";

const start = (session: CopySession, copy: Copy) => session.startContainer(copy.machine, copy.container).pipe(
  Effect.map(ended),
  Effect.catch((error) => Effect.succeed(`didn't start: ${reasonOf(error, copy.server)}`)),
);

const stop = (session: CopySession, copy: Copy) => session.stopContainer(copy.machine, copy.container).pipe(
  Effect.as(null),
  Effect.catch((error) => Effect.succeed(`didn't stop: ${reasonOf(error, copy.server)}`)),
);

const restart = (session: CopySession, copy: Copy) => session.restartContainer(copy.machine, copy.container).pipe(
  Effect.map(ended),
  Effect.catch((error) => Effect.succeed(`didn't restart: ${reasonOf(error, copy.server)}`)),
);

/** What a restart that failed left of `copy`, read from its Server: nothing to say when it still gets requests or a deploy replaced it. */
const leftDown = Effect.fn("ServiceControl.leftDown")(function* (session: CopySession, { namespace, service }: Asked, copy: Copy) {
  const now = yield* Effect.option(session.observeService(namespace, service));
  if (Option.isNone(now) || now.value.unanswered.some((server) => server.machine === copy.machine)) return ` It may be down there. Check ${service}.`;
  const left = now.value.copies.find((one) => one.container === copy.container);
  return left === undefined || (left.state === "running" && left.routed) ? "" : ` It's down there until you start or deploy ${service}.`;
});

/** Act on every copy the Servers list, one at a time for a restart, which ends at the first copy that doesn't come back. */
export const controlCopies = Effect.fn("ServiceControl.copies")(function* (session: CopySession, { namespace, service, action }: Asked) {
  const seen = yield* session.observeService(namespace, service);
  const copies = seen.copies.filter((copy) => !copy.hook);
  const unanswered = seen.unanswered.map((server) => server.name);
  if (copies.length === 0) {
    return yield* unanswered.length === 0
      ? new NotFound({ message: `No service named ${service} runs in ${namespace}.`, userFacing: true })
      : new Unavailable({ message: `No server that answered runs ${service}. ${unanswered.join(", ")} didn't answer.`, userFacing: true });
  }
  const act = { restart, stop, start }[action];
  const done: string[] = [];
  const failed: { server: string; reason: string }[] = [];
  const settle = (copy: Copy) => Effect.map(act(session, copy), (reason) => {
    if (reason === null) done.push(copy.server);
    else failed.push({ server: copy.server, reason });
  });
  if (action !== "restart") yield* Effect.forEach(copies, settle, { concurrency: "unbounded", discard: true });
  else for (const copy of copies) {
    yield* settle(copy);
    const last = failed.at(-1);
    if (last === undefined) continue;
    if (!last.reason.includes("until you start or deploy")) last.reason += yield* leftDown(session, { namespace, service, action }, copy);
    break;
  }
  return { done, failed, untouched: copies.slice(done.length + failed.length).map((copy) => copy.server), unanswered } satisfies ServiceControlled;
});

/**
 * Restart, stop or start what already runs, over Cloud's own connection. It names existing containers and nothing else:
 * each Server keeps their image, settings and place, and refuses to start one whose approval no longer stands.
 *
 * The work outlives its caller, so a closed tab or a dropped request never leaves a restart between its stop and start.
 */
const control = Effect.fn("ServiceControl.control")(function* (actor: Actor, organizationId: string, asked: Asked, patience: Duration.Input) {
  const runtime = yield* OrganizationRuntime;
  const acting = Effect.scoped(Effect.gen(function* () {
    const opened = yield* runtime.open(organizationId);
    if (opened.status === "no_connection") return yield* new Conflict({ message: "This Organization has no servers yet.", userFacing: true });
    if (opened.status === "unreachable") return yield* new Unavailable({ message: SERVERS_UNANSWERED_MESSAGE, userFacing: true });
    return yield* controlCopies(opened.connected, asked).pipe(Effect.mapError((error): NotFound | Unavailable | Validation => {
      if (error instanceof NotFound || error instanceof Unavailable) return error;
      return rpcErrorCode(error) === "invalid_argument"
        ? new Validation({ message: `${asked.service} isn't a service's name.`, field: "service", userFacing: true })
        : new Unavailable({ message: SERVERS_UNANSWERED_MESSAGE, cause: error, userFacing: true });
    }));
  }));
  const ended = yield* acting.pipe(
    Effect.tap((result) => Effect.logInfo("Service control", { ...asked, organizationId, userId: actor.userId, ...result })),
    Effect.tapError((error) => Effect.logWarning("Service control failed", { ...asked, organizationId, userId: actor.userId, error: error.message })),
    finishedAloneWithin(patience),
  );
  return Option.match(ended, {
    onNone: (): ServiceControl => ({ finished: false }),
    onSome: (result): ServiceControl => ({ finished: true, ...result }),
  });
});

/** The Environment's Namespace. Ployz's own is refused: its web server and DNS serve everyone, and are no person's Service. */
const environmentNamespace = (name: string) => Effect.flatMap(parseNamespace(name), (namespace) =>
  placeOf(namespace).kind === "system"
    ? new Validation({ message: `Ployz runs ${namespace} itself.`, field: "namespace", userFacing: true })
    : Effect.succeed(namespace));

export const controlService = Effect.fn("ServiceControl.person")(function* (actor: Actor, input: Asked & { readonly organizationSlug: string }) {
  const { organizationSlug, service, action } = input;
  const namespace = yield* environmentNamespace(input.namespace);
  const { organization } = yield* requireAccess(actor, organizationSlug, "services:control", landsIn(namespace));
  return yield* control(actor, organization.id, { namespace, service, action }, "90 seconds");
});

export const controlServiceForAgent = Effect.fn("ServiceControl.agent")(function* (caller: AgentCaller, input: Asked) {
  const namespace = yield* environmentNamespace(input.namespace);
  yield* requireAccessById(caller, caller.organization.id, "services:control", landsIn(namespace));
  return yield* control(caller, caller.organization.id, { ...input, namespace }, "50 seconds");
});
