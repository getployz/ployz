import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { type Caller, FULL_GRANT, READ_GRANT, ciGrant, type TokenGrant } from "#/modules/identity/actor";
import { type MemberRole, PERMISSIONS, type Permission, refusalFor } from "#/modules/organization/permissions";
import { SUPPORT_SHOWS_NONE } from "#/modules/support-access/support-access";
import { beyondEnvironment, decide, denied, type Lands, type OrganizationRule, OWNER_OR_ADMIN, type Who } from "./decide";

const SHOP_PRODUCTION = "00000000-0000-4000-8000-0000000000a1";
const SHOP_STAGING = "00000000-0000-4000-8000-0000000000a2";
const BLOG_STAGING = "00000000-0000-4000-8000-0000000000a3";
const OUTSIDE = "This token can deploy only to the Environment it was made for.";

const member = (role: MemberRole, grant?: TokenGrant): Who => ({
  role,
  support: null,
  credential: grant === undefined ? { kind: "session", id: "session" } : { kind: "token", id: "token", grant, made: "cli" },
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
    const read = READ_GRANT;
    expect(refusal(member("owner", read), "changes:deploy")).toBe("This token's grant doesn't include changes:deploy.");
    expect(refusal(member("member", read), "servers:shell")).toBe(refusalFor("servers:shell"));
    expect(refusal(member("owner", read), "logs:read")).toBeNull();
  });

  it("lets a Deploy token's Store write through, which the Store holds to its Environment", () => {
    expect(refusal(member("owner", ciGrant(SHOP_STAGING)), "changes:deploy", "store")).toBeNull();
  });

  it("refuses a token held to an Environment a write that lands in the Organization or another Environment", () => {
    const scoped = member("owner", { permissions: ["servers:operate", "changes:deploy", "logs:read"], environment: SHOP_STAGING });
    expect(refusal(scoped, "servers:operate")).toBe(OUTSIDE);
    expect(refusal(scoped, "changes:deploy", { environment: SHOP_PRODUCTION })).toBe(OUTSIDE);
    expect(refusal(scoped, "changes:deploy", { environment: BLOG_STAGING })).toBe(OUTSIDE);
    expect(refusal(scoped, "changes:deploy", { environment: SHOP_STAGING })).toBeNull();
    expect(refusal(scoped, "logs:read")).toBeNull();
    expect(refusal(member("owner", FULL_GRANT), "servers:operate")).toBeNull();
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

describe("decide with the Organization's rules", () => {
  const rule = (effect: OrganizationRule["effect"], action: OrganizationRule["action"], environment: string | null = null, kind: OrganizationRule["kind"] = null): OrganizationRule =>
    ({ id: `${effect}-${action}`, effect, action, environment, kind, token: null, setterProtects: true });
  const ci: Who = { ...member("owner", FULL_GRANT), via: "cli" };
  const at = (environment: string, rules: ReadonlyArray<OrganizationRule>) => ({ lands: { environment }, approver: true, rules });

  it("refuses only the kind and Environment a deny names", () => {
    const rules = [rule("deny", "deploy", SHOP_PRODUCTION, "ci")];
    expect(decide(ci, "deploy", at(SHOP_PRODUCTION, rules))).toMatchObject({ effect: "deny", rule: { source: "organization" } });
    expect(decide({ ...ci, via: "agent" }, "deploy", at(SHOP_PRODUCTION, rules)).effect).toBe("deny");
    expect(decide(ci, "deploy", at(SHOP_STAGING, rules)).effect).toBe("allow");
    expect(decide(caller("owner", "cli"), "deploy", at(SHOP_PRODUCTION, rules)).effect).toBe("allow");
  });

  it("asks before a signed-in person's or a token's change, but the dashboard's own click answers it", () => {
    const rules = [rule("ask", "deploy")];
    expect(decide(caller("owner", "cli"), "deploy", at(SHOP_STAGING, rules))).toMatchObject({ effect: "ask", who: "person", rule: { source: "organization" } });
    expect(decide(ci, "deploy", at(SHOP_STAGING, rules)).effect).toBe("ask");
    expect(decide(caller("owner", "dashboard"), "deploy", at(SHOP_STAGING, rules)).effect).toBe("allow");
  });

  it("lets an allow lift an agent's built-in ask, never a member's in a Protected Environment, a deny's, or a role's", () => {
    const allow = [rule("allow", "deploy", SHOP_STAGING, "agent")];
    expect(decide(caller("member", "agent"), "deploy", at(SHOP_STAGING, allow)).effect).toBe("allow");
    expect(decide(caller("member", "agent"), "deploy", at(SHOP_PRODUCTION, allow)).effect).toBe("ask");
    expect(decide(caller("member", "agent"), "deploy", { ...at(SHOP_STAGING, allow), protected: true })).toMatchObject({ effect: "ask", who: "protector" });
    expect(decide(caller("owner", "agent"), "deploy", { ...at(SHOP_STAGING, allow), protected: true }).effect).toBe("allow");
    expect(decide(caller("owner", "agent"), "save", { ...at(SHOP_STAGING, [rule("allow", "save", SHOP_STAGING, "agent")]), protected: true }).effect).not.toBe("allow");
    expect(decide(caller("owner", "agent"), "deploy", { ...at(SHOP_STAGING, [rule("allow", "deploy", SHOP_STAGING)]), protected: true }).effect).toBe("allow");
    const yours = [rule("allow", "deploy", SHOP_STAGING, "full")];
    expect(decide(caller("owner", "cli"), "deploy", { ...at(SHOP_STAGING, yours), protected: true })).toMatchObject({ effect: "allow", rule: { source: "organization" } });
    expect(decide(caller("member", "cli"), "deploy", { ...at(SHOP_STAGING, yours), protected: true })).toMatchObject({ effect: "ask", who: "protector" });
    const leftAdmin = [{ ...rule("allow", "deploy", SHOP_STAGING, "agent"), setterProtects: false }];
    expect(decide(caller("owner", "agent"), "deploy", { ...at(SHOP_STAGING, leftAdmin), protected: true })).toMatchObject({ effect: "ask", who: "protector" });
    expect(decide(caller("member", "agent"), "deploy", at(SHOP_STAGING, [...allow, rule("ask", "deploy")])).effect).toBe("ask");
    expect(decide(caller("member", "agent"), "deploy", at(SHOP_STAGING, [...allow, rule("deny", "deploy", null, "agent")])).effect).toBe("deny");
  });

  describe("a CI key an owner or admin made for a Protected Environment", () => {
    const key: Who = { ...member("owner", ciGrant(SHOP_PRODUCTION)), via: "cli" };
    const allow = { ...rule("allow", "deploy", SHOP_PRODUCTION), token: "token" };
    const allowed = [allow];
    const production = (rules: ReadonlyArray<OrganizationRule>, destroys = false) => ({ ...at(SHOP_PRODUCTION, rules), protected: true, destroys });

    it("deploys there without asking, and still can't destroy", () => {
      expect(decide(key, "deploy", production([]))).toMatchObject({ effect: "ask", who: "protector" });
      expect(decide(key, "deploy", production(allowed))).toMatchObject({ effect: "allow", rule: { source: "organization" } });
      expect(decide(key, "deploy", production(allowed, true)).effect).toBe("deny");
      expect(decide(key, "retry", production(allowed, true)).effect).toBe("deny");
    });

    it("asks again once its maker can't protect it, for another token, or through an agent", () => {
      expect(decide(key, "deploy", production([{ ...allow, setterProtects: false }]))).toMatchObject({ effect: "ask", who: "protector" });
      expect(decide({ ...key, credential: { kind: "token", id: "other", grant: ciGrant(SHOP_PRODUCTION), made: "cli" } }, "deploy", production(allowed)).effect).toBe("ask");
      expect(decide({ ...key, via: "agent" }, "deploy", production(allowed)).effect).toBe("ask");
      expect(decide({ ...member("member", ciGrant(SHOP_PRODUCTION)), via: "cli" }, "deploy", production(allowed))).toMatchObject({ effect: "ask", who: "protector" });
      expect(decide(key, "deploy", production([rule("allow", "deploy", SHOP_PRODUCTION, "ci")]))).toMatchObject({ effect: "ask", who: "protector" });
      expect(decide(key, "deploy", production([...allowed, rule("deny", "deploy", SHOP_PRODUCTION, "ci")])).effect).toBe("deny");
    });
  });

  it("shows an Organization deny or ask over a built-in one, so a surface enforcing only the Organization's still sees it", () => {
    const protectedAt = (rules: ReadonlyArray<OrganizationRule>) => ({ ...at(SHOP_PRODUCTION, rules), protected: true });
    expect(decide(caller("member", "cli"), "deploy", protectedAt([rule("deny", "deploy", SHOP_PRODUCTION)])).rule.source).toBe("organization");
    expect(decide(caller("member", "agent"), "deploy", protectedAt([rule("ask", "deploy")]))).toMatchObject({ effect: "ask", who: "protector", rule: { source: "organization" } });
  });
});
