import { describe, expect, it } from "vitest";
import { presetGrant } from "#/modules/identity/token-grant";
import type { MemberRole } from "#/modules/organization/permissions";
import type { Who } from "./decide";
import { effective, type Where } from "./effective";

const PRODUCTION = "00000000-0000-4000-8000-0000000000a1";
const STAGING = "00000000-0000-4000-8000-0000000000a2";

const person = (role: MemberRole, via: Who["via"] = "cli"): Who => ({ role, support: null, via, credential: { kind: "session", id: "session" } });
const token = (grant: Parameters<typeof presetGrant>[0]): Who => ({ role: "owner", support: null, via: "cli", credential: { kind: "token", id: "t", grant: presetGrant(grant), made: "cli" } });
const at = (environment: string, isProtected = false): Where => ({ lands: { environment }, protected: isProtected, approver: true, rules: [] });

describe("effective", () => {
  it("lets a Deploy token deploy only in its Environment, and refuses one that destroys something", () => {
    const deploy = token({ preset: "deploy", environmentId: STAGING });
    expect(effective(deploy, "deploy", at(STAGING))).toMatchObject({ effect: "allow", destroying: { effect: "deny", rule: { id: "token:grant" } } });
    expect(effective(deploy, "deploy", at(PRODUCTION))).toMatchObject({ effect: "deny", destroying: null, rule: { id: "token:environment" } });
  });

  it("refuses a read-only token's save, which the Store refuses", () => {
    expect(effective(token({ preset: "read" }), "save", at(STAGING))).toMatchObject({ effect: "deny", destroying: null });
  });

  it("says an agent's save asks only when it destroys something", () => {
    expect(effective(person("admin", "agent"), "save", at(STAGING))).toMatchObject({ effect: "allow", destroying: { effect: "ask", answers: "person" } });
    expect(effective(person("admin"), "save", at(STAGING))).toMatchObject({ effect: "allow", destroying: null });
  });

  it("asks someone who can protect it for a member's deploy to a Protected Environment", () => {
    expect(effective(person("member"), "deploy", at(PRODUCTION, true))).toMatchObject({ effect: "ask", answers: "protector", rule: { id: "protected:deploy" } });
    expect(effective(person("admin"), "deploy", at(PRODUCTION, true))).toMatchObject({ effect: "allow" });
  });

  it("keeps an agent's ask for a harmless deploy beside the refusal of a destructive one", () => {
    const agentDeploy: Who = { ...token({ preset: "deploy", environmentId: STAGING }), via: "agent" };
    expect(effective(agentDeploy, "deploy", at(STAGING))).toMatchObject({ effect: "ask", destroying: { effect: "deny", rule: { id: "token:grant" } } });
  });
});
