import { describe, expect, it } from "vitest";
import { callerEnvironment, callerPermissions, ciGrant, FULL_GRANT, grantLabel, READ_GRANT, type TokenGrant } from "#/modules/identity/actor";
import { PERSON_ONLY, permissionsOf } from "#/modules/organization/permissions";

const STAGING = "00000000-0000-4000-8000-0000000000a4";

const READS = ["org:read", "members:read", "project:read", "variables:read", "logs:read", "metrics:read", "volumes:read", "servers:read"] as const;

const keyed = (role: "owner" | "admin" | "member") => permissionsOf(role).filter((permission) => !PERSON_ONLY.includes(permission));

const tokenOf = (role: "owner" | "admin" | "member", grant: TokenGrant) =>
  ({ role, support: null, credential: { kind: "token", id: "t", grant, made: "cli" } }) as const;

describe("a token's effective permissions", () => {
  it.each([
    ["member", FULL_GRANT, keyed("member")],
    ["admin", FULL_GRANT, keyed("admin")],
    ["owner", FULL_GRANT, keyed("owner")],
    ["member", READ_GRANT, READS],
    ["admin", READ_GRANT, [...READS, "audit:read"]],
    ["owner", READ_GRANT, [...READS, "audit:read"]],
    ["member", ciGrant(STAGING), [...READS, "changes:stage", "changes:deploy"]],
    ["admin", ciGrant(STAGING), [...READS, "audit:read", "changes:stage", "changes:deploy"]],
    ["owner", ciGrant(STAGING), [...READS, "audit:read", "changes:stage", "changes:deploy"]],
  ] as const)("a %s's token holds its role narrowed by its grant %#", (role, choice, expected) => {
    expect(new Set(callerPermissions(tokenOf(role, choice)))).toEqual(new Set(expected));
  });

  it("a Deploy token writes only its Environment, and the others write any", () => {
    expect(callerEnvironment(tokenOf("owner", ciGrant(STAGING)))).toBe(STAGING);
    expect(callerEnvironment(tokenOf("owner", READ_GRANT))).toBeUndefined();
    expect(callerEnvironment(tokenOf("owner", FULL_GRANT))).toBeUndefined();
  });

  it("a Full as you token follows its maker's role as it changes", () => {
    const grant = FULL_GRANT;
    expect(callerPermissions({ role: "member", support: null, credential: { kind: "token", id: "t", grant, made: "cli" } })).not.toContain("servers:add");
    expect(callerPermissions({ role: "admin", support: null, credential: { kind: "token", id: "t", grant, made: "cli" } })).toContain("servers:add");
  });

  it("names each preset for Tokens, and an unmigrated grant as Full as you", () => {
    expect(grantLabel(FULL_GRANT)).toBe("Full as you");
    expect(grantLabel(READ_GRANT)).toBe("Read only");
    expect(grantLabel(ciGrant(STAGING), "you", "shop/staging")).toBe("Deploy shop/staging");
  });
});
