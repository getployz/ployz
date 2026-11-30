import { describe, expect, it } from "vitest";
import { presetGrant } from "#/modules/identity/token-grant";
import type { MemberRole } from "#/modules/organization/permissions";
import type { Who } from "./decide";
import { effective, type Where } from "./effective";

const PRODUCTION = "00000000-0000-4000-8000-0000000000a1";
const STAGING = "00000000-0000-4000-8000-0000000000a2";

const person = (role: MemberRole, via: Who["via"] = "cli"): Who => ({ role, support: null, via, credential: { kind: "session", id: "session" } });
const at = (environment: string, isProtected = false): Where => ({ lands: { environment }, protected: isProtected, approver: true });

describe("effective", () => {
  it("refuses a Deploy token's deploy outside its Environment", () => {
    const token: Who = { role: "member", support: null, via: "cli", credential: { kind: "token", id: "t", grant: presetGrant({ preset: "deploy", environmentId: STAGING }) } };
    expect(effective(token, "deploy", at(STAGING))).toMatchObject({ effect: "allow" });
    expect(effective(token, "deploy", at(PRODUCTION))).toMatchObject({ effect: "deny", rule: { id: "token:environment" } });
  });

  it("says an agent's restart asks only when it interrupts something", () => {
    expect(effective(person("admin", "agent"), "service.restart", at(STAGING))).toMatchObject({ effect: "ask", when: "destroys", answers: "person" });
    expect(effective(person("admin"), "service.restart", at(STAGING))).toMatchObject({ effect: "allow", when: "always" });
  });

  it("asks someone who can protect it for a member's deploy to a Protected Environment", () => {
    expect(effective(person("member"), "deploy", at(PRODUCTION, true))).toMatchObject({ effect: "ask", answers: "protector", rule: { id: "protected:deploy" } });
    expect(effective(person("admin"), "deploy", at(PRODUCTION, true))).toMatchObject({ effect: "allow" });
  });

  it("refuses an operation whose permission the role lacks before any ask", () => {
    expect(effective(person("member", "agent"), "server.remove", at(STAGING))).toMatchObject({ effect: "deny", rule: { id: "role:servers:remove" } });
  });
});
