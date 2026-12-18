import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { type Caller, FULL_GRANT, READ_GRANT, ciGrant, type TokenGrant } from "#/modules/identity/actor";
import { type MemberRole, PERMISSIONS, type Permission, refusalFor } from "#/modules/organization/permissions";
import { SUPPORT_SHOWS_NONE } from "#/modules/support-access/support-access";
import { beyondEnvironment, decide, denied, type Lands, PERSON_ONLY_REFUSAL, type Who } from "./decide";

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

  it.each(["members:manage", "servers:add", "servers:shell", "servers:remove", "github:connect", "environments:approvals"] as const)(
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

  it("allows support an admin's work but not an owner's or changing what asks first", () => {
    expect(refusal(SUPPORT, "servers:shell")).toBeNull();
    for (const permission of ["environments:approvals", "org:billing", "org:delete"] as const) {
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

  it("lets an agent deploy without asking only where Agent deploys allows it", () => {
    const at = { lands: { environment: SHOP_STAGING }, approver: true, destroys: false };
    expect(decide(caller("owner", "agent"), "deploy", at)).toMatchObject({ effect: "ask", who: "person", rule: { id: "agent:deploys" } });
    expect(decide(caller("owner", "agent"), "deploy", { ...at, asks: { agent_deploys: "allow" } }))
      .toMatchObject({ effect: "allow", rule: { id: "agent:deploys", source: "setting" } });
    expect(decide(caller("owner", "agent"), "retry", { ...at, asks: { agent_deploys: "allow" } }).effect).toBe("allow");
  });

  it("asks a person before an agent's change destroys something unless Destructive deploys allows it", () => {
    const at = { lands: { environment: SHOP_STAGING }, approver: true, asks: { agent_deploys: "allow" } } as const;
    expect(decide(caller("member", "agent"), "deploy", { ...at, destroys: true })).toMatchObject({ effect: "ask", rule: { id: "agent:destroys" } });
    expect(decide(caller("member", "agent"), "deploy", at)).toMatchObject({ effect: "ask", destroys: true });
    expect(decide(caller("member", "agent"), "save", { ...at, destroys: false }).effect).toBe("allow");
    expect(decide(caller("member", "agent"), "deploy", { ...at, destroys: true, asks: { ...at.asks, destructive_deploys: "allow" } }).effect).toBe("allow");
    expect(decide(caller("member", "agent"), "service.stop", { ...at, destroys: false }).effect).toBe("allow");
    expect(decide(caller("member", "agent"), "volume.rollback", { ...at, destroys: true })).toMatchObject({ effect: "ask", who: "person" });
  });

  it("never asks before a person's own change, whatever it destroys, nor a CI key's that destroys nothing", () => {
    const at = { lands: { environment: SHOP_STAGING }, approver: true, destroys: true };
    expect(decide(caller("member", "cli"), "deploy", at).effect).toBe("allow");
    expect(decide(caller("member", "dashboard"), "deploy", at).effect).toBe("allow");
    expect(decide({ ...member("owner", ciGrant(SHOP_STAGING)), via: "cli" }, "deploy", { ...at, destroys: false }).effect).toBe("allow");
  });

  it("counts a CLI session an agent drives and an agent login token as an agent, never a CI key", () => {
    const at = { lands: { environment: SHOP_STAGING }, approver: true };
    expect(decide({ ...member("owner"), via: "agent" }, "deploy", at).effect).toBe("ask");
    expect(decide({ ...member("owner", ciGrant(SHOP_STAGING)), via: "agent" }, "deploy", at).effect).toBe("allow");
    const login: Who = { role: "owner", support: null, via: "cli", credential: { kind: "token", id: "login", grant: FULL_GRANT, made: "agent" } };
    expect(decide(login, "deploy", at).effect).toBe("ask");
  });

  it("asks a person before an agent removes a Server unless Server removals allows it, and lets it drain one", () => {
    const at = { lands: "organization", approver: true, destroys: true, confirms: true } as const;
    expect(decide(caller("admin", "agent"), "server.remove", at)).toMatchObject({ effect: "ask", who: "person", rule: { id: "agent:server_removals" } });
    expect(decide(caller("admin", "agent"), "server.forget", { ...at, asks: { server_removals: "allow" } })).toMatchObject({ effect: "ask", who: "you" });
    expect(decide(caller("admin", "agent"), "server.drain", { ...at, destroys: false, confirms: false }).effect).toBe("allow");
    expect(decide(caller("admin", "agent"), "server.set", { ...at, destroys: false, confirms: false }).effect).toBe("allow");
  });

  it("asks whoever runs ployz to confirm an operation that destroys something, and lets the dashboard's dialog confirm it", () => {
    const at = { lands: "organization", approver: true, destroys: true, confirms: true } as const;
    expect(decide(caller("admin", "cli"), "server.remove", at)).toMatchObject({ effect: "ask", who: "you", rule: { id: "you:destroys" } });
    expect(decide(caller("admin", "dashboard"), "server.remove", at).effect).toBe("allow");
  });

  it("refuses an agent or a key what only a person does, whatever its role or grant", () => {
    const key: Who = { ...member("owner", { permissions: ["environments:approvals", "members:manage", "tokens:create", "github:connect"], environment: null }), via: "cli" };
    for (const permission of ["environments:approvals", "members:manage", "tokens:create", "github:connect"] as const) {
      expect(decide(caller("owner", "agent"), permission)).toMatchObject({ effect: "deny", reason: PERSON_ONLY_REFUSAL, rule: { id: "person:only" } });
      expect(decide(key, permission)).toMatchObject({ effect: "deny", rule: { id: "person:only" } });
      expect(decide(caller("owner", "cli"), permission).effect).toBe("allow");
    }
  });

  it("refuses a key anything that destroys, even what its grant holds, and lets it run what destroys nothing", () => {
    const key: Who = { ...member("owner", { permissions: null, environment: null }), via: "cli" };
    const at = { lands: "organization", approver: true, destroys: true, confirms: true } as const;
    for (const action of ["server.forget", "namespace.clean", "servers.forget_all"] as const) {
      expect(decide(key, action, at)).toMatchObject({ effect: "deny", rule: { id: "key:destroys" } });
    }
    expect(decide(key, "remove", { lands: { environment: SHOP_STAGING }, destroys: true })).toMatchObject({ effect: "deny", rule: { id: "key:destroys" } });
    expect(decide(key, "server.forget", { lands: "organization", approver: true, destroys: false }).effect).toBe("allow");
  });

  it("asks a person's passkey for a Deploy nothing its caller holds signs, whatever the settings say", () => {
    const at = { lands: { environment: SHOP_STAGING }, approver: true, unsigned: true, asks: { agent_deploys: "allow" } } as const;
    expect(decide(caller("owner", "cli"), "deploy", at)).toMatchObject({ effect: "ask", who: "person", rule: { id: "unsigned:deploy" } });
    expect(decide(caller("owner", "agent"), "deploy", at)).toMatchObject({ effect: "ask", rule: { id: "unsigned:deploy" } });
  });
});
