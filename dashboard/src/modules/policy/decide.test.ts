import type { ConfigCommand } from "@ployz/sdk";
import { Effect } from "effect";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { approvalAsks, asksApproval } from "#/modules/config-store/store-asks";
import { protectorOnly } from "#/modules/config-store/protected.server";
import { type Caller, callerCan, type Credential } from "#/modules/identity/actor";
import { presetGrant } from "#/modules/identity/token-grant";
import type { OperationAsked } from "#/modules/operations/asked";
import { gateOperation } from "#/modules/operations/gate.server";
import { unheld } from "#/modules/operations/operations.server";
import { admit, lacks, type Lands } from "#/modules/organization/access.server";
import { type MemberRole, PERMISSIONS } from "#/modules/organization/permissions";
import { SUPPORT_SHOWS_NONE } from "#/modules/support-access/support-access";
import { Database } from "#/server/database.server";
import { decide, type Decision, inEnvironment, OWNER_OR_ADMIN, storeChange } from "./decide";

const HERE = "00000000-0000-4000-8000-0000000000a1";
const THERE = "00000000-0000-4000-8000-0000000000a2";
const organization = { id: "00000000-0000-4000-8000-000000000001", slug: "acme" };

const ROLES = ["owner", "admin", "member", "support", "nobody", "billing"] as const;
const CREDENTIALS: ReadonlyArray<Credential> = [
  { kind: "session", id: "session" },
  { kind: "oauth", id: "grant", client: "claude" },
  { kind: "token", id: "full", grant: presetGrant({ preset: "full" }) },
  { kind: "token", id: "read", grant: presetGrant({ preset: "read" }) },
  { kind: "token", id: "deploy", grant: presetGrant({ preset: "deploy", environmentId: HERE }) },
  { kind: "token", id: "protects", grant: { permissions: ["environments:protect", "changes:deploy", "services:control"], environment: HERE } },
];
const VIAS = ["dashboard", "cli", "agent"] as const;
const LANDS: ReadonlyArray<Lands> = ["reads", "store", "organization", { environment: HERE }, { environment: THERE }];
const BOOLS = [true, false] as const;

/** Every caller the matrix weighs: the Organization's roles, support, a stored role outside them, and no one, by every credential and surface. */
const callers = ROLES.flatMap((role) => CREDENTIALS.flatMap((credential) => VIAS.map((via): Caller => ({
  userId: "user-1",
  organization,
  credential,
  role: role === "support" || role === "nobody" ? null : asTestDouble<MemberRole>()(role),
  support: role === "support" ? SUPPORT_SHOWS_NONE : null,
  via,
}))));

const named = (caller: Caller) => `${caller.role ?? (caller.support === null ? "nobody" : "support")} ${caller.credential.id} ${caller.via}`;

/** The refusal a decision words, or null when it allows. */
const refusal = (decision: Decision) => decision.effect === "deny" ? decision.reason : null;

/** A Database that answers who owns the Organization: a person when `approver`, else only an agent's anonymous user. */
const owners = (approver: boolean) => {
  const rows = [{ anonymous: !approver }];
  const query = {
    [Symbol.iterator]: () => Effect.succeed(rows)[Symbol.iterator](),
    selectDistinct: () => query,
    from: () => query,
    innerJoin: () => query,
    where: () => query,
  };
  return asTestDouble<Database["Service"]>()({ drizzle: query });
};

describe("decide restates the permission helpers", () => {
  it("words every permission as lacks, unheld and the Organization gate do, wherever it lands", () => {
    for (const caller of callers) for (const permission of PERMISSIONS) for (const lands of LANDS) {
      const decided = decide(caller, permission, { lands });
      const at = `${named(caller)} ${permission} ${JSON.stringify(lands)}`;
      expect(refusal(decided), at).toBe(lacks(caller, permission, lands));
      if (lands === "organization" || inEnvironment(lands)) {
        const old = unheld(caller, permission, inEnvironment(lands) ? lands.environment : undefined);
        expect(refusal(decided), at).toBe(old === null ? null : old.refusal.message);
      }
      const grant = caller.credential.kind === "token" ? caller.credential.grant : undefined;
      const gate = admit({
        userId: caller.userId,
        facts: { organization, role: caller.role, supportAllowed: caller.support !== null, supportShows: SUPPORT_SHOWS_NONE },
        isStaff: caller.support !== null,
        permission,
        grant,
        lands,
      });
      if (gate.kind !== "not_found") expect(refusal(decided), at).toBe(gate.kind === "forbidden" ? gate.message : null);
    }
  });

  it("answers callerCan for members, and protectorOnly in each Environment", () => {
    for (const caller of callers) for (const permission of PERMISSIONS) {
      expect(decide({ ...caller, support: null }, permission, { lands: "store" }).effect === "allow", named(caller)).toBe(callerCan(caller, permission));
    }
    for (const caller of callers) for (const environment of [HERE, THERE, ""]) {
      expect(refusal(decide(caller, "environments:protect", { lands: { environment } })), named(caller)).toBe(protectorOnly(caller, environment)?.message ?? null);
    }
  });
});

const COMMANDS = [
  { command: "publish" },
  { command: "sync" },
  { command: "remove" },
  { command: "cancel" },
  { command: "admit", admit: "deploy" },
  { command: "admit", admit: "retry" },
  { command: "admit", admit: "shut_down" },
  { command: "admit", admit: "remove" },
  { command: "admit", admit: "reapply" },
  { command: "edit" },
  { command: "set_environment_protected" },
  { command: "discard" },
].map((command) => asTestDouble<ConfigCommand>()(command));

describe("decide restates which Store writes ask", () => {
  it("asks a person exactly when the CLI handler marks a write required, and how much of it", () => {
    for (const caller of callers) for (const command of COMMANDS) for (const approver of BOOLS) {
      // Outside a Protected Environment the Store asks nothing of a Sync or a Cancel, required or not (approval.rs
      // move_asks and approve_cancel), so Cloud's flag on them changes nothing and decide doesn't ask.
      const ignored = command.command === "sync" || command.command === "cancel";
      const required = caller.via === "agent" && asksApproval(caller.via, command) && approver && !ignored;
      const change = storeChange(command);
      const decided = change === null ? null : decide(caller, change, { approver });
      const at = `${named(caller)} ${JSON.stringify(command)} approver=${approver}`;
      expect(decided?.effect === "ask", at).toBe(required);
      if (decided?.effect === "ask") expect(decided.destroys === true ? "destroys" : "every_deploy", at).toBe(approvalAsks(caller.via, command));
    }
  });
});

describe("decide restates the Store's Protected cancel", () => {
  it("refuses a member's cancel of another member's Deploy, never of their own (removal/mod.rs cancel)", () => {
    const member: Caller = { userId: "user-1", organization, credential: { kind: "session", id: "session" }, role: "member", support: null, via: "cli" };
    const place = { lands: { environment: HERE }, protected: true, approver: true };
    expect(decide(member, "cancel", { ...place, guarded: true })).toMatchObject({ effect: "deny", reason: OWNER_OR_ADMIN });
    expect(decide(member, "cancel", { ...place, guarded: false }).effect).toBe("allow");
  });
});

const NO_EFFECTS = { effects: [] };
const ASKS = [
  { name: "nothing", asks: NO_EFFECTS, destroys: false },
  { name: "effects", asks: { effects: [{ kind: "stops_service" as const, name: "web", node: `${HERE}/web`, path: "services.web" }] }, destroys: true },
  { name: "alwaysAsks", asks: { ...NO_EFFECTS, alwaysAsks: true as const }, destroys: true },
  { name: "asksAgents", asks: { ...NO_EFFECTS, asksAgents: true as const }, destroys: true },
];

const gated = (caller: Caller, approver: boolean, asked: OperationAsked) =>
  Effect.runPromise(gateOperation(caller, null, asked).pipe(Effect.provideService(Database, owners(approver))));

const effectOf = (old: Effect.Success<ReturnType<typeof gateOperation>>) => old.ok ? "allow" : old.asksPerson === true ? "ask" : "deny";

describe("decide restates the operation gate", () => {
  it("allows, asks or refuses an operation as gateOperation does, Protected or not", async () => {
    for (const caller of callers) for (const isProtected of BOOLS) for (const guarded of BOOLS) for (const approver of BOOLS) for (const { name, asks, destroys } of ASKS) {
      // As guardedVolume marks a Volume Run that interrupts what runs, for a caller who can't protect its Environment.
      const marked = isProtected && guarded && protectorOnly(caller, HERE) !== null;
      const asked: OperationAsked = { subject: `volume:${HERE}/data`, verb: "restore", name: "data", preview: null, ...asks, ...(marked && { protected: "production" }) };
      const old = await gated(caller, approver, asked);
      const decided = decide(caller, "volume.restore", { lands: { environment: HERE }, protected: isProtected, guarded, approver, destroys });
      const at = `${named(caller)} protected=${isProtected} guarded=${guarded} approver=${approver} asks=${name}`;
      expect(decided.effect, at).toBe(effectOf(old));
      if (!old.ok && decided.effect === "deny") expect(decided.reason, at).toBe(old.refusal.message);
    }
  });

  it("refuses an unprotect to whoever can't protect the Environment, then gates it as the CLI and the sidebar do", async () => {
    for (const caller of callers) for (const environment of [HERE, THERE]) for (const approver of BOOLS) {
      const asked: OperationAsked = {
        subject: `environment:${environment}`, verb: "unprotect", name: "shop/production", preview: null,
        effects: [{ kind: "unprotects_environment", name: "production", node: environment, path: "production.protected" }],
      };
      const refused = protectorOnly(caller, environment);
      const old = refused === null ? effectOf(await gated(caller, approver, asked)) : "deny";
      const decided = decide(caller, "environment.unprotect", { lands: { environment }, protected: true, approver, destroys: true });
      const at = `${named(caller)} ${environment} approver=${approver}`;
      expect(decided.effect, at).toBe(old);
      if (refused !== null) expect(refusal(decided), at).toBe(refused.message);
    }
  });
});
