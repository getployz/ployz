import type { RuleSourceView, SavedRule } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { admission } from "./deploy-tap";
import { ready } from "./rule-view.test-fixture";
import { deviceRuleCovers } from "./signed-source.server";

describe("deviceRuleCovers", () => {
  const source = (service: string, repository_id: number) => asTestDouble<RuleSourceView>()({ service, repository_id, branch: "main" });
  const sources = [source("web", 11), source("api", 12), source("worker", 13)];
  type BranchRuleBody = { readonly ended?: boolean; readonly source: { readonly repository_id: number; readonly branch: string }; readonly services: readonly { readonly name: string }[] };
  const rule = (body: BranchRuleBody): SavedRule => ({ rule: { body: JSON.stringify(body), signatures: [] }, births: {}, prior: null });
  const signed = rule({ source: { repository_id: 11, branch: "main" }, services: [{ name: "web" }, { name: "worker" }] });
  const admits = (covered: readonly string[]) => admission({
    plan: { unsigned: [], sources: ["web", "api", "worker"], picks: [] }, servers: ready, source: undefined,
    covered: new Set(covered), carriedPickBuilders: new Set(), rule: { kind: "none" },
  });

  // Catches a CLI Deploy whose own rule renewal was sent to an approval page, and a rule that waves through a Service it doesn't build.
  it("covers only the Services the rule names on its own repository and branch", () => {
    const covered = deviceRuleCovers(signed, sources);

    expect(covered).toEqual(new Set(["web"]));
    expect(admits([...covered, "api"])).toMatchObject({ kind: "ask" });
    expect(admits([...covered, "api", "worker"])).toMatchObject({ kind: "admit" });
  });

  it("covers nothing once the rule is ended", () => {
    expect(deviceRuleCovers(rule({ ended: true, source: { repository_id: 11, branch: "main" }, services: [{ name: "web" }] }), sources)).toEqual(new Set());
  });
});
