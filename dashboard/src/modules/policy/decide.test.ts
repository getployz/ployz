import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import type { Caller } from "#/modules/identity/actor";
import { presetGrant, type TokenGrant } from "#/modules/identity/token-grant";
import { type MemberRole, PERMISSIONS, type Permission, refusalFor } from "#/modules/organization/permissions";
import { SUPPORT_SHOWS_NONE } from "#/modules/support-access/support-access";
import { beyondEnvironment, decide, denied, type Lands, OWNER_OR_ADMIN, type Who } from "./decide";

const SHOP_PRODUCTION = "00000000-0000-4000-8000-0000000000a1";
const SHOP_STAGING = "00000000-0000-4000-8000-0000000000a2";
const BLOG_STAGING = "00000000-0000-4000-8000-0000000000a3";
const OUTSIDE = "This token can deploy only to the Environment it was made for.";

const member = (role: MemberRole, grant?: TokenGrant): Who => ({
  role,
  support: null,
  credential: grant === undefined ? { kind: "session", id: "session" } : { kind: "token", id: "token", grant },
});
const SUPPORT: Who = { role: null, support: SUPPORT_SHOWS_NONE, credential: { kind: "session", id: "session" } };

const refusal = (who: Who, permission: Permission, lands?: Lands) => denied(decide(who, permission, { lands }));

describe("decide on a permission", () => {
  it.each(["org:read", "changes:deploy", "tokens:create", "approvals:answer"] as const)("allows every role %s", (permission) => {
    for (const role of ["member", "admin", "owner"] as const) expect(refusal(member(role), permission)).toBeNull();
  });

  it.each(["members:manage", "servers:add", "servers:shell", "servers:remove", "github:connect", "environments:protect"] as const)(
    "allows admins and owners %s but not members",
    (permission) => {
      expect(refusal(member("member"), permission)).toBe(refusalFor(permission));
      expect(refusal(member("admin"), permission)).toBeNull();
      expect(refusal(member("owner"), permission)).toBeNull();
    },
  );

  it.each(["org:billing", "org:delete"] as const)("allows only owners %s", (permission) => {
    expect(refusal(member("member"), permission)).toBe(refusalFor(permission));
    expect(refusal(member("admin"), permission)).toBe(refusalFor(permission));
    expect(refusal(member("owner"), permission)).toBeNull();
  });

  it("allows support an admin's work but not an owner's or protecting Environments", () => {
    expect(refusal(SUPPORT, "servers:shell")).toBeNull();
    for (const permission of ["environments:protect", "org:billing", "org:delete"] as const) {
      expect(refusal(SUPPORT, permission)).toBe(refusalFor(permission));
    }
  });

  it.each(["billing", "constructor", "__proto__"])("refuses a stored role outside the three (%s) without throwing", (stored) => {
    for (const permission of PERMISSIONS) expect(refusal(member(asTestDouble<MemberRole>()(stored)), permission)).toBe(refusalFor(permission));
  });

  it("holds what a token's grant leaves of the role, and refuses the rest by the grant", () => {
    const read = presetGrant({ preset: "read" });
    expect(refusal(member("owner", read), "changes:deploy")).toBe("This token's grant doesn't include changes:deploy.");
    expect(refusal(member("member", read), "servers:shell")).toBe(refusalFor("servers:shell"));
    expect(refusal(member("owner", read), "logs:read")).toBeNull();
  });

  it("lets a Deploy token's Store write through, which the Store holds to its Environment", () => {
    expect(refusal(member("owner", presetGrant({ preset: "deploy", environmentId: SHOP_STAGING })), "changes:deploy", "store")).toBeNull();
  });

  it("refuses a token held to an Environment a write that lands in the Organization or another Environment", () => {
    const scoped = member("owner", { permissions: ["servers:operate", "changes:deploy", "logs:read"], environment: SHOP_STAGING });
    expect(refusal(scoped, "servers:operate")).toBe(OUTSIDE);
    expect(refusal(scoped, "changes:deploy", { environment: SHOP_PRODUCTION })).toBe(OUTSIDE);
    expect(refusal(scoped, "changes:deploy", { environment: BLOG_STAGING })).toBe(OUTSIDE);
    expect(refusal(scoped, "changes:deploy", { environment: SHOP_STAGING })).toBeNull();
    expect(refusal(scoped, "logs:read")).toBeNull();
    expect(refusal(member("owner", presetGrant({ preset: "full" })), "servers:operate")).toBeNull();
  });

  it("lets anything without an Environment land anywhere", () => {
    for (const lands of ["reads", "store", "organization", { environment: SHOP_PRODUCTION }] as const) {
      expect(beyondEnvironment(undefined, lands)).toBeNull();
    }
    expect(beyondEnvironment(SHOP_STAGING, "reads")).toBeNull();
    expect(beyondEnvironment(SHOP_STAGING, "organization")).toBe(OUTSIDE);
  });

  it("names owners and admins for an admin permission and owners alone for an owner one", () => {
    expect(refusalFor("servers:add")).toBe("Only an owner or admin of this Organization can do this.");
    expect(refusalFor("org:billing")).toBe("Only an owner of this Organization can do this.");
  });
});

const caller = (role: MemberRole, via: Caller["via"]): Who => ({ ...member(role), via });

describe("decide on a change", () => {
  it("asks a person before an agent's Deploy, and lets a person's run", () => {
    expect(decide(caller("member", "agent"), "deploy", { approver: true })).toMatchObject({ effect: "ask", who: "person" });
    expect(decide(caller("member", "cli"), "deploy", { approver: true }).effect).toBe("allow");
    expect(decide(caller("member", "agent"), "deploy", { approver: false }).effect).toBe("allow");
  });

  it("asks an owner or admin before a member's Deploy into a Protected Environment, and refuses the member's other writes there", () => {
    const place = { lands: { environment: SHOP_PRODUCTION }, protected: true, approver: true };
    expect(decide(caller("member", "cli"), "deploy", place)).toMatchObject({ effect: "ask", who: "protector" });
    expect(decide(caller("member", "cli"), "save", place)).toMatchObject({ effect: "deny", reason: OWNER_OR_ADMIN });
    expect(decide(caller("admin", "cli"), "deploy", place).effect).toBe("allow");
  });

  it("refuses a member's cancel of another member's Deploy in a Protected Environment, never of their own (removal/mod.rs cancel)", () => {
    const place = { lands: { environment: SHOP_PRODUCTION }, protected: true, approver: true };
    expect(decide(caller("member", "cli"), "cancel", { ...place, guarded: true })).toMatchObject({ effect: "deny", reason: OWNER_OR_ADMIN });
    expect(decide(caller("member", "cli"), "cancel", { ...place, guarded: false }).effect).toBe("allow");
  });
});
