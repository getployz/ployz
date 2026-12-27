import "@tanstack/react-start/server-only";
import type { Drive, DriveReport, Patch, PushRule } from "@ployz/sdk";
import { Effect, Option, Schema } from "effect";
import { organizationAccess } from "#/modules/github/github-access";
import { createHash } from "node:crypto";
import { GithubAuthority } from "#/modules/github/github-authority.server";
import { GITHUB_BUILD_WORKFLOW_PATH, GITHUB_RULE_WORKFLOW } from "#/modules/github/github-build-workflow";
import { GithubApi, isGithubReadLimited, readGithubRepositoryContents, resolveGithubBranchHead } from "#/modules/github/github-observation.api";
import { findGithubRepositoryByIdForOrganization, findLinkedGithubLogin, listLinkedOrganizationIds } from "#/modules/github/github.repository";
import type { Actor } from "#/modules/identity/actor";
import { within } from "#/modules/inngest/attempt-row.server";
import { sendInngestEvent } from "#/modules/inngest/client";
import { organizationMachine } from "#/modules/machines/tables";
import { requireAccessById } from "#/modules/organization/access.server";
import { type ConnectedRuntimeClient, OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { refusalWords, rpcErrorCode } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { Unavailable, Validation } from "#/server/public-error";
import { dropShippedStaging, endHandOff, handOffStaging, listDrafts, noteUnshipped, parsePatch } from "#/modules/drafts/drafts.server";
import { stagedServices } from "#/modules/drafts/staged-source";
import {
  among, askedOf, askForHead, type BranchDrive, driveEnded, driveSkipped, driveStarted, dropAsk, dropPicks, endsOf, expectHead, keepPicks, NEVER_STARTED, readPicks,
  servicesOf, shipClock, shipsReplaced,
} from "./branch-ship.server";
import { type BranchToShip, branchLane, branchToShip, type DriveAsk, driveRequested, headKey, planKey } from "./driver.events";
import type { ServiceEnd, ServiceRef } from "./tables";

type Unbuilt = "actions" | "no_rule" | "unlinked" | "no_branch";

/** The report stays in the Inngest run's history and its log line; of a branch's drive, Cloud also keeps how the last one ended. */
export type DriveResult =
  | { readonly skipped: Unbuilt | "unreachable" }
  /** The minter gives out no more repositories' code this hour: drive the push again after this long. */
  | { readonly waitSeconds: number }
  | { readonly report: DriveReport };

type PushAsk = Extract<DriveAsk, { kind: "push" }>;
type HeadAsk = Extract<DriveAsk, { kind: "head" }>;
type SignedAsk = Extract<DriveAsk, { kind: "signed" }>;
type RulesAsk = Extract<DriveAsk, { kind: "signed_rules" }>;

/** What a Service's result says when a drive of its branch built nothing. */
const UNBUILT = {
  no_rule: { state: "failed", reason: "Deploy on push was turned off or changed for this branch. A person has to deploy the Service again." },
  unlinked: { state: "failed", reason: "Ployz Cloud can't read this repository: the person who connected GitHub lost access, or the repository was removed. An owner of its GitHub account can click Use existing in Organization → GitHub. Then push again." },
  no_branch: { state: "failed", reason: "The branch is gone from GitHub." },
  actions: { state: "unknown", reason: "GitHub Actions builds this branch and deploys it, so its workflow run on GitHub says how it went. To ship again, run the workflow again there." },
} as const satisfies Record<Unbuilt, Pick<ServiceEnd, "state" | "reason">>;

/** A workflow file's digest with CRLF read as LF, as GitHub's editors may save either. */
const workflowDigest = (text: string) => createHash("sha256").update(text.replaceAll("\r\n", "\n")).digest("hex");
const RULE_WORKFLOW_DIGEST = workflowDigest(GITHUB_RULE_WORKFLOW);

/** Whether a commit's `ployz-build.yml`, as GitHub's contents API encodes it, is the rule workflow a push runs. */
export function actionsBuilds(base64: string | undefined) {
  return base64 !== undefined && workflowDigest(Buffer.from(base64, "base64").toString("latin1")) === RULE_WORKFLOW_DIGEST;
}

/** Whether the commit's `ployz-build.yml` is the rule workflow, which GitHub Actions runs on every push. */
const actionsBuildsPush = Effect.fn("Driver.actionsBuildsPush")(function* (organizationId: string, ask: PushAsk) {
  const access = organizationAccess(organizationId, ask.installationId);
  const file = yield* readGithubRepositoryContents(access, { id: ask.repositoryId, fullName: ask.repository }, GITHUB_BUILD_WORKFLOW_PATH, ask.commit).pipe(
    Effect.map((found) => ("content" in found && found.encoding === "base64" ? found.content : undefined)),
    Effect.catchIf((error) => error._tag === "GithubObservationError" && error.code === "not_found", () => Effect.succeed(undefined)),
  );
  return actionsBuilds(file);
});

const collaboratorPermission = Schema.Struct({ permission: Schema.String });

/**
 * Whether the GitHub account that linked the installation can still read the push's repository. When it can't, as when
 * it left the GitHub organization, the link grants the Organization's Servers nothing.
 */
const linkStillReads = Effect.fn("Driver.linkStillReads")(function* (organizationId: string, ask: Pick<PushAsk, "installationId" | "repositoryId">) {
  const login = yield* findLinkedGithubLogin(organizationId, ask.installationId);
  if (login === null) return false;
  const permission = yield* (yield* GithubApi).json({
    access: organizationAccess(organizationId, ask.installationId),
    repositoryId: ask.repositoryId,
    path: `/repositories/${ask.repositoryId}/collaborators/${encodeURIComponent(login)}/permission`,
    operation: "read_collaborator_permission",
    schema: collaboratorPermission,
  }).pipe(
    Effect.map((answer) => answer.permission),
    Effect.catchIf((error) => error._tag === "GithubObservationError" && error.code === "not_found", () => Effect.succeed("none")),
  );
  return permission !== "none";
});

/** The linked installation a branch's repository is read through, with the repository's name now. */
const linkedSource = Effect.fn("Driver.linkedSource")(function* (organizationId: string, ask: PushAsk | HeadAsk) {
  if (ask.kind === "push") return { installationId: ask.installationId, repository: ask.repository };
  const found = yield* findGithubRepositoryByIdForOrganization(organizationId, ask.repositoryId);
  return found === null ? null : { installationId: found.installationId, repository: found.fullName };
});

/** The commit a push named, or the one the branch points at now; null when the branch is gone. */
const commitToShip = Effect.fn("Driver.commitToShip")(function* (
  organizationId: string, ask: PushAsk | HeadAsk, source: Pick<PushAsk, "installationId" | "repository">,
) {
  if (ask.kind === "push") return ask.commit;
  const head = yield* resolveGithubBranchHead(
    organizationAccess(organizationId, source.installationId), { id: ask.repositoryId, fullName: source.repository }, `refs/heads/${ask.branch}`,
  );
  return head.state === "present" ? head.headSha : null;
});

/** The new Services staged in each Environment of `rules`: one that isn't, and never ran, was discarded. */
const stagedBeside = Effect.fn("Driver.stagedBeside")(function* (organizationId: string, rules: readonly PushRule[]) {
  const { staged } = yield* listDrafts(organizationId);
  return Object.fromEntries(rules.map(({ namespace }) =>
    [namespace, stagedServices(staged.find((one) => one.namespace === namespace)?.patch ?? {})]));
});

/** `rules` with only the Services that `ships`, less each rule none of whose do. */
const onlyOf = (rules: readonly PushRule[], ships: (service: ServiceRef) => boolean) => rules.flatMap((rule) => {
  const services = rule.services.filter((service) => ships({ namespace: rule.namespace, service }));
  return services.length === 0 ? [] : [{ ...rule, services }];
});

/** The Services of `rules` by their Environment, as the Engine takes the only ones a drive ships. */
const byNamespace = (rules: readonly PushRule[]) => {
  const only: Record<string, string[]> = {};
  for (const { namespace, services } of rules) only[namespace] = [...only[namespace] ?? [], ...services];
  return only;
};

/**
 * The Drive a push becomes, or why nothing builds it. Cloud reads the repository's code, its workflow included, only
 * once a rule the Servers hold, signed by a key they trust now, covers the push's branch, and only while the linking
 * GitHub account can still read the repository.
 */
const pushDrive = Effect.fn("Driver.pushDrive")(function* (
  organizationId: string, ask: PushAsk | HeadAsk, session: ConnectedRuntimeClient, asked: readonly ServiceRef[] | undefined,
) {
  const covering = (yield* session.pushRules()).filter(({ source }) => source.repository_id === ask.repositoryId && source.branch === ask.branch);
  const rules = asked === undefined ? covering : onlyOf(covering, among(asked));
  if (rules.length === 0) return { rules, commit: null, skipped: "no_rule" } as const;
  const source = yield* linkedSource(organizationId, ask);
  if (source === null || !(yield* linkStillReads(organizationId, { ...source, repositoryId: ask.repositoryId }))) {
    return { rules, commit: ask.kind === "push" ? ask.commit : null, skipped: "unlinked" } as const;
  }
  const commit = yield* commitToShip(organizationId, ask, source);
  if (commit === null) return { rules, commit, skipped: "no_branch" } as const;
  const push: PushAsk = { kind: "push", ...source, repositoryId: ask.repositoryId, branch: ask.branch, commit };
  if (yield* actionsBuildsPush(organizationId, push)) return { rules, commit, skipped: "actions" } as const;
  const reader = yield* (yield* GithubAuthority).readToken(source.installationId, { repositoryId: ask.repositoryId, permission: "contents" });
  const staged = yield* stagedBeside(organizationId, rules);
  if (ask.kind === "push" && ask.sentAt !== undefined) yield* dropPicks(organizationId, servicesOf(rules), ask.sentAt);
  const kept = (yield* readPicks(organizationId)).filter(among(servicesOf(rules)));
  const only = asked === undefined && kept.length === 0 ? undefined : byNamespace(onlyOf(rules, (service) => !among(kept)(service)));
  return { rules, commit, kept, drive: { kind: "push", repository_id: ask.repositoryId, branch: ask.branch, commit, reader, staged, only } satisfies Drive };
}, Effect.catchIf(isGithubReadLimited, (error) => Effect.succeed({ waitSeconds: error.retryAfterSeconds })));

function signedDrive(ask: SignedAsk | RulesAsk): Drive {
  const drive = ask.kind === "signed_rules" ? { kind: "rules", rules: ask.rules } : {
    kind: "signed", namespace: ask.namespace, specs: ask.specs, versions: ask.versions, removals: ask.removals ?? [],
    first_copies: ask.firstCopies ?? {}, patch: ask.shipped, after: ask.after,
  };
  // SAFETY: `rules`, `specs` and `versions` stay `unknown` here; `client.drive` decodes the whole Drive and refuses one that doesn't parse.
  return drive as Drive;
}

/**
 * Whether a Deploy ran every step, held each Server's lease throughout and left no silent Server on an old copy, so what
 * it shipped can leave staging. The rule `ployz deploy` drops its staging by.
 */
export const ranEverywhere = ({ ended }: DriveReport["deploys"][number]) => ended.status !== "refused" && ended.left_behind.length === 0
  && (ended.status === "unchanged" || (ended.outcome.type === "success" && ended.partial.length === 0 && ended.unreached.length === 0));

const SILENT = "The last deploy ran, but a server didn't answer and may still run the version before.";
const LOST = "Ployz Cloud lost the last deploy before it ended, so these changes may or may not be live.";

type Deployed = Extract<DriveReport["deploys"][number]["ended"], { status: "deployed" }>;

/** What stopped a Deploy, without what Docker said: History keeps that. */
function stopped({ outcome, stopped_by: words }: Deployed) {
  if (words === undefined) return "a server didn't say why.";
  const service = /^([a-z0-9-]+): /u.exec(words)?.[1] ?? "a service";
  const error = outcome.type === "failed" && "failed" in outcome ? outcome.failed.error : undefined;
  if (error?.type === "machine") {
    return error.action === "PullImage" ? `Couldn't pull ${service}'s image.` : `${service}: ${error.error.message}`;
  }
  if (error?.type === "health" && error.failure.type === "runtime" && error.failure.observation.state === "restarting") {
    return `${service} didn't start: it keeps restarting. Check its logs.`;
  }
  return words.replaceAll(/\b([0-9a-f]{12})[0-9a-f]{52}\b/gu, "$1");
}

/** Why what a Deploy shipped is still staged, by the first that didn't run everywhere. */
function unshipped(report: DriveReport) {
  const ended = report.deploys.find((run) => !ranEverywhere(run))?.ended;
  if (ended === undefined || ended.status === "unchanged") return SILENT;
  if (ended.status === "refused") return `The last deploy was refused: ${ended.message}`;
  if (ended.outcome.type !== "success") return `The last deploy stopped: ${stopped(ended)}`;
  return ended.partial.length > 0 ? "Another deploy ran at the same time as the last one, so these changes may not be live." : SILENT;
}

/** End the first builds that waited for the drive `after`, which `reason` kept from starting. */
export const dropBuilds = Effect.fn("Driver.dropBuilds")(function* (
  organizationId: string, after: string, branches: readonly BranchToShip[], reason: string,
) {
  const dropped: number[] = yield* Effect.forEach(branches, (branch) => dropAsk({ organizationId, key: headKey(after, branch), ...branch }, reason));
  return dropped.reduce((sum, one) => sum + one, 0);
});

/** Say a hand-off whose run failed for good or was cancelled left its changes staged, and started none of its first builds. */
export const closeLostPlan = Effect.fn("Driver.closePlan")(function* (organizationId: string, key: string, ask: SignedAsk | RulesAsk) {
  if (ask.kind === "signed_rules") return yield* dropBuilds(organizationId, ask.plan === undefined ? key : planKey(key), ask.builds ?? [], NEVER_STARTED);
  const dropped = yield* dropBuilds(organizationId, key, ask.ships ?? [], NEVER_STARTED);
  if (ask.shipped === undefined) return dropped;
  yield* noteUnshipped(organizationId, ask.namespace, ask.shipped, LOST);
  yield* endHandOff(organizationId, ask.namespace, ask.shipped);
  return dropped + 1;
});

const landed = (run: DriveReport["deploys"][number]) => run.ended.status === "unchanged"
  || (run.ended.status === "deployed" && run.ended.outcome.type === "success");

/** Whether every Deploy of a drive landed, so what waits on it can go. */
export const allLanded = (report: DriveReport) => report.deploys.every(landed);

/** The branches the rules a Server holds now deploy. */
export const heldBranches = (report: DriveReport): readonly BranchToShip[] => report.rules.flatMap(({ branch, held }) =>
  branch === undefined || held.length === 0 ? [] : [{ repositoryId: branch.repository_id, branch: branch.branch }]);

const UNREACHED = "Your servers didn't answer. Ployz tries again.";

const PlannedImage = Schema.Struct({ name: Schema.String, container: Schema.Struct({ image: Schema.String }) });

/**
 * What a signed plan is about to replace. The Servers say it, not the signer's clock: a plan signed after a rollback
 * replaces the image it names itself, and one that a push got ahead of replaces an image its signer never saw. Read it
 * in a step before the drive's, so a retry of the drive still knows what ran before it began.
 */
export const readReplaced = Effect.fn("Driver.replaced")(function* (organizationId: string, { namespace, specs }: Pick<SignedAsk, "namespace" | "specs">) {
  const at = yield* shipClock();
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return yield* new Unavailable({ message: UNREACHED, userFacing: true });
  const { specs: running } = yield* opened.connected.installedSpecs(namespace);
  const planned = specs.flatMap((spec) => Option.toArray(Schema.decodeUnknownOption(PlannedImage)(spec)));
  const replaced = planned.filter(({ name, container }) => {
    const newest = running.find((spec) => spec.name === name);
    return newest !== undefined && newest.container.image !== container.image;
  });
  return { at, planned: planned.map(({ name }) => name), replaced: replaced.map(({ name }) => name) };
}, Effect.scoped);

/** The Services whose image `patch` picks itself, as a rollback does. */
const picksOf = (patch: Patch): ServiceRef[] => Object.values(patch.services ?? {}).flatMap((change) =>
  "edit" in change && change.edit.edits.some((edit) => "image" in edit) ? [{ namespace: patch.namespace, service: change.edit.name }] : []);

/** Ship again what a push shipped on `branches` and a plan took the place of, less each Service whose image the person picked in it. */
export const shipOvertaken = Effect.fn("Driver.shipOvertaken")(function* (
  organizationId: string, { namespace, shipped }: Pick<SignedAsk, "namespace" | "shipped">, branches: readonly BranchToShip[],
  before: Effect.Success<ReturnType<typeof readReplaced>>,
) {
  const picked = shipped === undefined ? [] : picksOf(yield* parsePatch(shipped, namespace));
  const overtaken = yield* shipsReplaced(organizationId, branches, { ...before, namespace });
  for (const { services, ...branch } of overtaken) {
    const ships = services.filter((service) => !among(picked)(service));
    if (ships.length > 0) yield* askForHead(organizationId, branch, ships);
  }
  return overtaken.length;
});

/** How many of the Servers that missed a rule its log entry names; it counts the rest. */
const MISSED_LOGGED = 5;

/** How one Deploy of a drive ended, for its run's log: specs and versions stay out of it. */
function endedOf(run: DriveReport["deploys"][number]) {
  const where = { namespace: run.namespace, rule: run.rule ?? null };
  switch (run.ended.status) {
    case "unchanged": return { ...where, status: run.ended.status, leftBehind: run.ended.left_behind };
    case "refused": return { ...where, status: run.ended.status, message: run.ended.message };
    case "deployed": return {
      ...where, status: run.ended.status, outcome: run.ended.outcome.type, partial: run.ended.partial, unreached: run.ended.unreached,
      leftBehind: run.ended.left_behind,
    };
  }
}

/** Have the Servers run `drive`, and log how it ended. */
const driven = Effect.fn("Driver.driven")(function* (session: ConnectedRuntimeClient, organizationId: string, drive: Drive) {
  const report = yield* session.drive(drive).pipe(
    Effect.catchIf((error) => rpcErrorCode(error) === "invalid_argument", (error): Effect.Effect<DriveReport, Validation> => drive.kind === "signed"
      ? Effect.succeed({ rules: [], deploys: [{ namespace: drive.namespace, ended: { status: "refused", message: refusalWords(error) } }] })
      : Effect.fail(new Validation({ message: `This drive can't run: ${refusalWords(error)}`, userFacing: true }))),
  );
  yield* Effect.logInfo("Drive ended.", { organizationId, kind: drive.kind, deploys: report.deploys.map(endedOf) });
  return report;
});

/** Ship one commit of a branch, and record how that goes for each Service its rules cover. */
const runBranchDrive = Effect.fn("Driver.runBranch")(function* (
  organizationId: string, ask: PushAsk | HeadAsk, key: string, session: ConnectedRuntimeClient,
) {
  const branch: BranchDrive = { organizationId, key, repositoryId: ask.repositoryId, branch: ask.branch };
  const asked = yield* pushDrive(organizationId, ask, session, ask.kind === "head" ? yield* askedOf(branch, ask.services) : undefined);
  if ("waitSeconds" in asked) {
    yield* Effect.logInfo("Push waits for the read limit.", { organizationId, repositoryId: ask.repositoryId, ...asked });
    return asked;
  }
  const { rules, commit, skipped } = asked;
  if (skipped !== undefined) {
    yield* Effect.logInfo("Push not built.", { organizationId, repositoryId: ask.repositoryId, skipped });
    // A push no rule covers was never going to ship, so it leaves the branch's last result alone.
    if (ask.kind === "head" || rules.length > 0) yield* driveSkipped(branch, commit, servicesOf(rules), UNBUILT[skipped]);
    return { skipped } satisfies DriveResult;
  }
  yield* driveStarted(branch, asked.commit, servicesOf(rules));
  const report = yield* driven(session, organizationId, asked.drive);
  yield* driveEnded(branch, endsOf(rules, report, asked.kept));
  return { report } satisfies DriveResult;
});

/** Run one drive. `key` is its event's, by which a branch's last drive is recorded. */
export const runDrive = Effect.fn("Driver.run")(function* (organizationId: string, ask: DriveAsk, key: string) {
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") {
    // The next follow reads the tags again, so a follow doesn't retry; a push or a plan does.
    if (ask.kind === "follow") return { skipped: "unreachable" } satisfies DriveResult;
    return yield* new Unavailable({ message: UNREACHED, userFacing: true });
  }
  if (ask.kind === "push" || ask.kind === "head") return yield* runBranchDrive(organizationId, ask, key, opened.connected);
  const drive = ask.kind === "follow" ? { kind: "follow" } satisfies Drive : signedDrive(ask);
  const report = yield* driven(opened.connected, organizationId, drive);
  for (const { missed, held, ...rule } of report.rules) {
    if (missed.length > 0) {
      yield* Effect.logWarning("Servers don't hold a signed rule that names them.", {
        organizationId, ...rule, held: held.length, missed: missed.length, first: missed.slice(0, MISSED_LOGGED),
      });
    }
  }
  if (ask.kind === "signed" && ask.shipped !== undefined) {
    if (ask.handedAt !== undefined && allLanded(report)) yield* keepPicks(organizationId, picksOf(yield* parsePatch(ask.shipped, ask.namespace)), ask.handedAt);
    if (report.deploys.every(ranEverywhere)) yield* dropShippedStaging(organizationId, ask.namespace, ask.shipped);
    else yield* noteUnshipped(organizationId, ask.namespace, ask.shipped, within(unshipped(report)));
    yield* endHandOff(organizationId, ask.namespace, ask.shipped);
  }
  return { report } satisfies DriveResult;
}, Effect.scoped);

/** A push to a branch, as GitHub sends it. Tags and deleted branches deploy nothing. */
export type BranchPush = {
  readonly deliveryId: string;
  readonly installationId: number;
  readonly repositoryId: number;
  readonly repository: string;
  readonly branch: string;
  readonly commit: string;
};

/** Ask each Organization linked to the push's installation to drive it, keyed by the delivery. */
export const drivePush = Effect.fn("Driver.drivePush")(function* (push: BranchPush) {
  const organizations = yield* listLinkedOrganizationIds(push.installationId);
  // One send for every Organization, so a failure leaves none of them asked and GitHub's redelivery asks them all.
  if (organizations.length > 0) {
    const sentAt = yield* shipClock();
    yield* sendInngestEvent(organizations.map((organizationId) => driveRequested.create({
      organizationId,
      key: `push:${push.deliveryId}`,
      lane: branchLane(organizationId, push.repositoryId, push.branch),
      ask: {
        kind: "push",
        installationId: push.installationId,
        repositoryId: push.repositoryId,
        repository: push.repository,
        branch: push.branch,
        commit: push.commit,
        sentAt,
      },
    })));
  }
  return organizations.length;
});

/** Every Organization with a paired Server: the tag follow's fan-out. */
export const listFollowedOrganizationIds = Effect.fn("Driver.listFollowedOrganizationIds")(function* () {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.selectDistinct({ id: organizationMachine.organizationId }).from(organizationMachine);
  return rows.map((row) => row.id);
});

/** The most a hand-off carries: past it, a client deploys the plan itself. */
const MAX_HAND_OFF_BYTES = 256 * 1024;
/** The most rules one hand-off brings, as the Engine's driver also holds it to. */
const MAX_HAND_OFF_RULES = 16;

export const HandOffInput = Schema.Struct({
  organizationId: Schema.String,
  /** The client's own key for this hand-off, so sending it again starts nothing new. */
  key: Schema.String.check(Schema.isMinLength(16), Schema.isMaxLength(64)),
  namespace: Schema.String,
  specs: Schema.Array(Schema.Unknown),
  versions: Schema.Array(Schema.Unknown),
  removals: Schema.optional(Schema.Array(Schema.String)),
  firstCopies: Schema.optional(Schema.Record(Schema.String, Schema.String)),
  shipped: Schema.optional(Schema.String),
  rules: Schema.optional(Schema.Array(Schema.Unknown)),
  /** The branches the Services added from GitHub first build from. Only a rule in `rules` that Servers hold ships one. */
  builds: Schema.optional(Schema.Array(Schema.Struct({ ...branchToShip.fields, services: Schema.Array(Schema.String) }))),
});

/** The newest of `patches` that together stay within `bytes`, as JSON. */
function newestWithin(bytes: number, patches: readonly Patch[]) {
  const kept: string[] = [];
  let left = bytes;
  for (const patch of [...patches].reverse()) {
    const json = JSON.stringify(patch);
    left -= Buffer.byteLength(json);
    if (left < 0) break;
    kept.unshift(json);
  }
  return kept.length === 0 ? undefined : kept;
}

/** Hand Cloud a plan a person signed, to run after the client that signed it is gone. */
export const handOffSignedPlan = Effect.fn("Driver.handOff")(function* (caller: Actor, input: typeof HandOffInput.Type) {
  yield* requireAccessById(caller, input.organizationId, "changes:deploy");
  const spare = MAX_HAND_OFF_BYTES - Buffer.byteLength(JSON.stringify(input));
  if (spare < 0) {
    return yield* new Validation({ message: "This plan is too large to hand to Ployz Cloud. Deploy it from this computer.", userFacing: true });
  }
  const rules = input.rules ?? [];
  const deploys = input.specs.length > 0 || (input.removals ?? []).length > 0;
  if (!deploys && rules.length === 0) {
    return yield* new Validation({ message: "This plan has nothing to deploy or remove.", userFacing: true });
  }
  if (rules.length > MAX_HAND_OFF_RULES) {
    return yield* new Validation({
      message: `This deploy changes deploy on push for ${rules.length} branches, and one deploy may change at most ${MAX_HAND_OFF_RULES}.`, userFacing: true,
    });
  }
  const { organizationId, namespace } = input;
  const key = `signed:${input.key}`;
  const builds = input.builds?.map(({ services, ...branch }) => ({ ...branch, services: services.map((service) => ({ namespace, service })) }));
  const own = `${organizationId}:${key}`;
  const waits = yield* (yield* Database).transaction(Effect.gen(function* () {
    const { before, lane } = input.shipped === undefined ? { before: [], lane: own }
      : yield* handOffStaging(organizationId, namespace, input.shipped, own);
    const plan = {
      namespace, specs: input.specs, versions: input.versions, removals: input.removals, firstCopies: input.firstCopies,
      shipped: input.shipped, after: newestWithin(spare, before), handedAt: yield* shipClock(),
    };
    for (const { services, ...branch } of builds ?? []) {
      yield* dropPicks(organizationId, services);
      yield* expectHead({ organizationId, key: headKey(deploys ? planKey(key) : key, branch), ...branch }, services);
    }
    yield* sendInngestEvent(driveRequested.create({
      organizationId, key, lane,
      ask: rules.length === 0 ? { kind: "signed", ...plan } : { kind: "signed_rules", rules, plan: deploys ? plan : undefined, builds },
    }));
    return lane !== own;
  }));
  return { handedOff: true, waits } as const;
});
