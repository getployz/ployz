import { describe, expect, it } from "vitest";
import { callerEnvironment, callerPermissions } from "#/modules/identity/actor";
import { type BoundPreset, FULL_GRANT, grantLabel, presetGrant } from "#/modules/identity/token-grant";
import { permissionsOf } from "#/modules/organization/permissions";

const STAGING = "00000000-0000-4000-8000-0000000000a4";

const READS = ["org:read", "members:read", "project:read", "variables:read", "logs:read", "metrics:read", "volumes:read", "servers:read"] as const;

const tokenOf = (role: "owner" | "admin" | "member", choice: BoundPreset) =>
  ({ role, support: null, credential: { kind: "token", id: "t", grant: presetGrant(choice), made: "cli" } }) as const;

describe("a token's effective permissions", () => {
  it.each([
    ["member", { preset: "full" }, permissionsOf("member")],
    ["admin", { preset: "full" }, permissionsOf("admin")],
    ["owner", { preset: "full" }, permissionsOf("owner")],
    ["member", { preset: "read" }, READS],
    ["admin", { preset: "read" }, [...READS, "audit:read"]],
    ["owner", { preset: "read" }, [...READS, "audit:read"]],
    ["member", { preset: "deploy", environmentId: STAGING }, [...READS, "changes:stage", "changes:deploy"]],
    ["admin", { preset: "deploy", environmentId: STAGING }, [...READS, "audit:read", "changes:stage", "changes:deploy"]],
    ["owner", { preset: "deploy", environmentId: STAGING }, [...READS, "audit:read", "changes:stage", "changes:deploy"]],
  ] as const)("a %s's %o token holds its role narrowed by the preset", (role, choice, expected) => {
    expect(new Set(callerPermissions(tokenOf(role, choice)))).toEqual(new Set(expected));
  });

  it("a Deploy token writes only its Environment, and the others write any", () => {
    expect(callerEnvironment(tokenOf("owner", { preset: "deploy", environmentId: STAGING }))).toBe(STAGING);
    expect(callerEnvironment(tokenOf("owner", { preset: "read" }))).toBeUndefined();
    expect(callerEnvironment(tokenOf("owner", { preset: "full" }))).toBeUndefined();
  });

  it("a Full as you token follows its maker's role as it changes", () => {
    const grant = presetGrant({ preset: "full" });
    expect(callerPermissions({ role: "member", support: null, credential: { kind: "token", id: "t", grant, made: "cli" } })).not.toContain("servers:add");
    expect(callerPermissions({ role: "admin", support: null, credential: { kind: "token", id: "t", grant, made: "cli" } })).toContain("servers:add");
  });

  it("names each preset for Tokens, and an unmigrated grant as Full as you", () => {
    expect(grantLabel(FULL_GRANT)).toBe("Full as you");
    expect(grantLabel(presetGrant({ preset: "read" }))).toBe("Read only");
    expect(grantLabel(presetGrant({ preset: "deploy", environmentId: STAGING }), "you", "shop/staging")).toBe("Deploy shop/staging");
  });
});
