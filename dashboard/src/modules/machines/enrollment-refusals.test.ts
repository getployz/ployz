import { readFileSync, writeFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { approveWith, ENROLLMENT_REFUSALS, refuse } from "#/modules/machines/enrollment-refusals";
import { JoinApprovalRequired } from "#/modules/machines/enrollment";
import { machineErrorResponse } from "#/server/public-error";

const FIXTURE = new URL("../../../../core/crates/ployz/tests/fixtures/enrollment-refusals.json", import.meta.url);

const JOIN_CODE = "abcdefgh2jklmnpqrstu";

/** Every refusal an enroll route sends, as the CLI tests read it: its reason and what the person reads. */
function refusals() {
  const coded = Object.keys(ENROLLMENT_REFUSALS).map((reason) => refuse(reason as keyof typeof ENROLLMENT_REFUSALS));
  const approvals = [
    undefined,
    { kind: "device" as const, code: "k3m7q2xw9a" },
    { kind: "passkey" as const, code: "p4ss2key7z" },
  ].map((firstKey) => new JoinApprovalRequired({ message: approveWith(firstKey, JOIN_CODE) }));
  return [...coded, ...approvals];
}

describe("enrollment refusals", () => {
  it("match the core fixture ployz is tested against, so the CLI prints each one Cloud can send", () => {
    const sent = refusals().map((refusal) => ({ reason: refusal.reason, error: refusal.message }));
    if (process.env["PLOYZ_WRITE_REFUSALS_FIXTURE"] === "1") writeFileSync(FIXTURE, `${JSON.stringify(sent, null, 2)}\n`);
    const fixture: unknown = JSON.parse(readFileSync(FIXTURE, "utf8"));
    expect(sent, "core's enrollment-refusals.json is stale: rerun this test with PLOYZ_WRITE_REFUSALS_FIXTURE=1 and commit it")
      .toEqual(fixture);
  });

  it("go out with their sentence, a 409 and their reason in the headers a CLI reads", async () => {
    for (const refusal of refusals()) {
      const response = machineErrorResponse(refusal, { codeHeader: true });
      expect(response.status, refusal.reason).toBe(409);
      expect(response.headers.get("Ployz-Error-Code"), refusal.reason).toBe("CONFLICT");
      expect(response.headers.get("Ployz-Refusal-Reason"), refusal.reason).toBe(refusal.reason);
      expect(await response.json(), refusal.reason).toEqual({ error: refusal.message });
    }
  });
});
