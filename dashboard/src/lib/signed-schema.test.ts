import type { Signed } from "@ployz/sdk";
import { Schema } from "effect";
import { describe, expect, it } from "vitest";
import { SignedStep, withAdmission } from "./signed-schema";

const WITNESS = "a1".repeat(96);
const ADMISSION = "b2".repeat(96);


const grant: Signed = {
  body: JSON.stringify({ cluster: "CQkJ", key: "11".repeat(32), issued_at: 1_765_000_000_000, expires_at: 1_765_000_900_000 }),
  signatures: [],
  assertions: [{ credential_id: "Y3JlZGVudGlhbA", authenticator_data: "ZGF0YQ", client_data_json: "e30", signature: "c2lnbmF0dXJl" }],
};

/** A step of a session-signed bundle, as a deploy posts it: the bundle's witness rides on the bundle. */
const step: Signed = {
  body: JSON.stringify({ service: "api", spec: { image: "ghcr.io/acme/api@sha256:" + "0".repeat(64) } }),
  signatures: [],
  proposal: { body: JSON.stringify({ steps: ["api"] }), signatures: [{ key: "11".repeat(32), signature: "22".repeat(64) }], session: grant, witness: WITNESS },
};

const decode = Schema.decodeUnknownSync(Schema.fromJsonString(SignedStep));

describe("a signed step Cloud carries", () => {
  it("keeps the bundle's witness and the version's admission through Cloud's boundary", () => {
    const admitted = { ...step, admission: ADMISSION };
    expect(decode(JSON.stringify(admitted))).toEqual(admitted);
  });

  it.each([
    ["an uppercase witness", { ...step, proposal: { ...step.proposal, witness: WITNESS.toUpperCase() } }],
    ["a short admission", { ...step, admission: ADMISSION.slice(2) }],
    ["a witness that isn't text", { ...step, witness: 7 }],
  ])("refuses %s", (_, carried) => {
    expect(() => decode(JSON.stringify(carried))).toThrow();
  });
});

describe("a version's admission", () => {
  it("rides on the version a Server admitted, leaving its bundle's witness alone", () => {
    expect(withAdmission(step, { receipt: ADMISSION })).toEqual({ ...step, admission: ADMISSION });
  });

  it.each([
    ["did not admit it locally", null],
    ["is offline", undefined],
    ["returned a malformed answer", { receipt: "not hex" }],
  ])("keeps the existing proof when the answering Server %s", (_, admitted) => {
    const held = { ...step, admission: ADMISSION };
    expect(withAdmission(held, admitted)).toEqual(held);
    expect(withAdmission(step, admitted)).toEqual(step);
  });
});
