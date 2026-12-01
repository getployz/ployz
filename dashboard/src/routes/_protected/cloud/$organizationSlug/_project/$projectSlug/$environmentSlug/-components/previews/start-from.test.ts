import type { EnvironmentListing } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { startFromChoices } from "./start-from";

const environment = (name: string, more: Partial<EnvironmentListing> = {}): EnvironmentListing => ({
  id: name, name, default: false, copied_from: null, removal: null, merged: false, ...more,
});

describe("startFromChoices", () => {
  it("never offers production or a Protected environment as a preview's copy", () => {
    const choices = startFromChoices([environment("production", { default: true }), environment("live"), environment("staging")], ["live"]);
    expect(choices.filter((choice) => choice.never === null).map((choice) => choice.name)).toEqual(["staging"]);
  });

  it("never offers a PR Environment, which the Store refuses as a start-from", () => {
    const choices = startFromChoices([environment("staging"), environment("pr-140", { pull_request: { repository_id: 1, number: 140 } })], []);
    expect(choices.map((choice) => choice.name)).toEqual(["staging"]);
  });
});
