import "@tanstack/react-start/server-only";
import { eq } from "drizzle-orm";
import { Clock, Effect, Option, Schema } from "effect";
import { dropShippedStaging, readStaging, parseNamespace } from "#/modules/drafts/drafts.server";
import { lessLanding } from "#/modules/drafts/staged-fields";
import { readServiceShip } from "#/modules/driver/branch-ship.server";
import { type HandOffInput, handOffSignedPlan } from "#/modules/driver/drive.server";
import type { Actor } from "#/modules/identity/actor";
import { organizationMachine } from "#/modules/machines/tables";
import { requireAccess } from "#/modules/organization/access.server";
import { trustedPasskeys } from "#/modules/passkeys/passkeys.server";
import { landsIn } from "#/modules/policy/decide";
import { loadOrganizationConnections, SERVER_REACH_TIMEOUT_MS } from "#/modules/runtime/connections.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { ServerLacks } from "#/modules/runtime/daemon-compat";
import { Ployz, pinImageDigests, refusalWords, rpcErrorCode, sdkFailureMessage } from "#/modules/runtime/ployz.server";
import { firstBuildFrom } from "./environment-model";
import { publicRegistries, registryHost } from "./registry-host.server";
import { readOrganizationSealingKey } from "#/modules/sealing/sealing-key.server";
import { Database } from "#/server/database.server";
import { Conflict, Unavailable, Validation } from "#/server/public-error";

type Org = { readonly organizationSlug: string };
type FirstBuild = NonNullable<typeof HandOffInput.Type["builds"]>[number];

/**
 * What this browser needs to ask the Servers to trust its key for one visit: the Cluster, each Member a Key step names,
 * and each Server's Management Identity to dial, those that just answered Cloud first. None of it is what the browser later signs: it reads every spec from
 * the Servers itself.
 */
export const browserTerms = Effect.fn("LiveCluster.terms")(function* (actor: Actor, input: Org) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "changes:deploy");
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({
    id: organizationMachine.machineId, name: organizationMachine.machineName, identity: organizationMachine.managementIdentity,
  }).from(organizationMachine).where(eq(organizationMachine.organizationId, organization.id));
  const servers = rows.flatMap((row) => row.identity === null ? [] : [{ id: row.id, name: row.name ?? row.id, identity: row.identity }]);
  if (servers.length === 0) return { kind: "no_servers" } as const;
  const cluster = (yield* readOrganizationSealingKey(organization.id))?.publicKey ?? null;
  const members = ((yield* trustedPasskeys(organization.id, { skipOffline: true })) ?? []).flatMap(({ member }) => member ?? []);
  if (cluster === null || members.length === 0) return { kind: "unreachable" } as const;
  const answered = new Set<string>(members.map((member) => member.id));
  const named = [...servers.filter((server) => answered.has(server.id)), ...servers.filter((server) => !answered.has(server.id))];
  return { kind: "ready", cluster, members, servers: named } as const;
});

/** A Key step that trusts a browser's key and nothing else: Cloud relays only that through here. */
const BrowserStep = Schema.Struct({
  body: Schema.fromJsonString(Schema.Struct({
    change: Schema.Struct({
      kind: Schema.Literal("trust"),
      key: Schema.Struct({ kind: Schema.Literal("client"), access: Schema.Struct({ kind: Schema.Literal("browser") }) }),
    }),
  })),
});

/** Hand each Server the Key step this person's passkey signed for their browser's key. Cloud can't forge or widen it. */
export const trustBrowserKey = Effect.fn("LiveCluster.trustBrowser")(function* (actor: Actor, input: Org & { readonly step: string }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "changes:deploy");
  const step = yield* Schema.decodeUnknownEffect(Schema.fromJsonString(Schema.Unknown))(input.step).pipe(
    Effect.mapError(() => new Validation({ message: "That approval isn't one Ployz can read.", userFacing: true })),
  );
  if (Option.isNone(Schema.decodeUnknownOption(BrowserStep)(step))) {
    return yield* new Validation({ message: "That approval doesn't trust a browser's key.", userFacing: true });
  }
  const loaded = yield* loadOrganizationConnections(organization.id);
  if (loaded.kind !== "ready" || loaded.connections.length === 0) {
    return yield* new Unavailable({ message: "Couldn't reach your servers. Try again.", userFacing: true });
  }
  const ployz = yield* Ployz;
  const expect = loaded.sealingPublicKey === null ? null : { sealingPublicKey: loaded.sealingPublicKey, allowUnverified: true };
  const answers = yield* Effect.scoped(Effect.gen(function* () {
    const session = yield* ployz.connect({ connections: loaded.connections, timeoutMs: SERVER_REACH_TIMEOUT_MS, expect });
    // SAFETY: each Server parses the whole step and checks its passkey answer; Cloud only carries it.
    return yield* session.trustKey(step as Parameters<typeof session.trustKey>[0]);
  })).pipe(Effect.mapError(() => new Unavailable({ message: "Couldn't reach your servers. Try again.", userFacing: true })));
  return answers.map((answer) => answer.answer === "refused"
    ? { machine: answer.machine, trusted: false, reason: answer.reason }
    : { machine: answer.machine, trusted: true, reason: null });
});

/** The Environment's staged changes, the same ones `ployz diff` reads. */
export const environmentStaging = Effect.fn("LiveCluster.staging")(function* (actor: Actor, input: Org & { readonly namespace: string }) {
  const namespace = yield* parseNamespace(input.namespace);
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "project:read");
  return yield* readStaging(organization.id, namespace);
});

/** How the first build of each Service staged from GitHub goes, by name. One nobody asked for yet is left out. */
export const firstBuilds = Effect.fn("LiveCluster.firstBuilds")(function* (actor: Actor, input: Org & { readonly namespace: string }) {
  const namespace = yield* parseNamespace(input.namespace);
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "project:read");
  const { sources } = yield* readStaging(organization.id, namespace);
  const now = yield* Clock.currentTimeMillis;
  const builds = yield* Effect.forEach(Object.keys(sources), (service) => Effect.map(readServiceShip(organization.id, { namespace, service }), (ship) => {
    const build = ship === null ? null : firstBuildFrom(ship, now);
    return build === null ? [] : [[service, build] as const];
  }));
  return Object.fromEntries(builds.flat());
});

/**
 * Take what the Servers already run out of the Environment's staging, whoever deployed it, and answer what is left. Cloud
 * reads the Servers itself, after the staging it judges, so an edit staged since then stays.
 */
export const dropRanStaging = Effect.fn("LiveCluster.dropRan")(function* (actor: Actor, input: Org & { readonly namespace: string }) {
  const namespace = yield* parseNamespace(input.namespace);
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "changes:stage", landsIn(namespace));
  const staged = yield* readStaging(organization.id, namespace);
  const opened = yield* (yield* OrganizationRuntime).open(organization.id);
  if (opened.status !== "connected") return staged;
  const ran = yield* Effect.option(opened.connected.alreadyRuns(lessLanding(staged.patch, staged.landing)));
  if (Option.isNone(ran)) return staged;
  yield* dropShippedStaging(organization.id, namespace, JSON.stringify(ran.value));
  return yield* readStaging(organization.id, namespace);
}, Effect.scoped);

/** The digest `tag` names, read by a Server with the login the Servers keep. */
export const pinPrivate = Effect.fn("LiveCluster.pinPrivate")(function* (organizationId: string, tag: string) {
  const refuse = (message: string) => new Conflict({ message, userFacing: true });
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return yield* refuse(`Your servers didn't answer, and ${tag} needs a login.`);
  const read = yield* opened.connected.resolveImage(tag).pipe(
    Effect.catch((error) => Effect.gen(function* () {
      if (!(error instanceof ServerLacks)) return yield* refuse(refusalWords(error));
      const listed = yield* Effect.option(opened.connected.listMachines());
      return yield* refuse(sdkFailureMessage(error, Option.isSome(listed) ? listed.value.machines.map(({ machine }) => machine) : []));
    })),
  );
  if (read === "no_login") return yield* refuse(`${tag} needs a login. Add one in Organization settings.`);
  if (read === "unread") return yield* refuse(`${registryHost(tag)} gave no image for ${tag} with the saved login. Check the tag, or save the login again.`);
  return [{ tag, image: `${tag}@${read.digest}` }];
}, Effect.scoped);

/**
 * The digest each tag runs as now, read from its registry. Cloud picks it, so the browser checks each is its tag by
 * digest and the person reads the whole reference before signing.
 */
export const pinTags = Effect.fn("LiveCluster.pin")(function* (actor: Actor, input: Org & { readonly tags: ReadonlyArray<string> }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "changes:deploy");
  yield* publicRegistries(input.tags);
  // The registry's own words stay in Cloud's log: they can carry what a private host answered.
  const pins = yield* Effect.forEach(input.tags, (tag) => pinImageDigests([tag]).pipe(
    Effect.catch((error) => rpcErrorCode(error) === "unauthenticated" ? pinPrivate(organization.id, tag)
      : Effect.logWarning("Pinning image digests failed.", error.cause).pipe(
        Effect.andThen(Effect.fail(new Conflict({ message: `Couldn't read ${tag}'s digest from ${registryHost(tag)}.`, userFacing: true }))),
      )),
  ), { concurrency: "unbounded" });
  return pins.flat();
});

const SignedPlan = Schema.Struct({ specs: Schema.Array(Schema.Unknown), versions: Schema.Array(Schema.Unknown), rules: Schema.Array(Schema.Unknown) });

/** Hand drive-deploy the plan this person's passkey signed, so it finishes after the tab closes. */
export const handOffDeploy = Effect.fn("LiveCluster.handOff")(function* (
  actor: Actor,
  input: Org & {
    readonly key: string; readonly namespace: string; readonly plan: string; readonly removals: ReadonlyArray<string>;
    readonly firstCopies: Readonly<Record<string, string>>; readonly shipped: string; readonly builds: ReadonlyArray<FirstBuild>;
  },
) {
  const namespace = yield* parseNamespace(input.namespace);
  const { specs, versions, rules } = yield* Schema.decodeUnknownEffect(Schema.fromJsonString(SignedPlan))(input.plan).pipe(
    Effect.mapError(() => new Validation({ message: "That plan isn't one Ployz can read.", userFacing: true })),
  );
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "changes:deploy", landsIn(namespace));
  return yield* handOffSignedPlan(actor, {
    organizationId: organization.id, key: input.key, namespace, specs, versions, rules,
    removals: input.removals, firstCopies: input.firstCopies, shipped: input.shipped, builds: input.builds,
  });
});
