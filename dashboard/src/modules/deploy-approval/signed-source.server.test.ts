import type { PostedVersion, RuleSourceView, SavedRule } from "@ployz/sdk";
import { versionSteps } from "@ployz/sdk/authority";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { admission } from "./deploy-tap";
import { CLUSTER, ready, view } from "./rule-view.test-fixture";
import { deviceRuleCovers, sourceServices } from "./signed-source.server";

/** One tap's bundle and the Source step it drafts for web, the repository owned by `owner`. */
const tap = (owner: number) => {
  const { sources, target } = view();
  const draft = versionSteps({
    cluster: CLUSTER, namespace: "app", services: [], operation: "4".repeat(32), issued_at: 1_000, expires_at: 601_000,
    seed: Array.from({ length: 16 }, () => 3), against: { trusted: { devices: [], passkeys: [], grants: [] }, containers: [] },
    source: { rules: [], sources, target, machines: ["1".repeat(32)], owner_id: owner },
  });
  if (draft?.source === undefined) throw new Error("a first Deploy signs a rule");
  return { bundle: draft.bundle, body: draft.source.body };
};

/** `body` carried under `bundle`, as a decision posts the rule its passkey signed. */
const saved = (body: string, bundle: string): SavedRule => ({ rule: { body, signatures: [], proposal: { body: bundle, signatures: [] } }, births: {}, prior: null });

/** A version a decision posts, signed under `bundle`. */
const posted = (bundle: string): PostedVersion => ({ statement: { body: "{}", signatures: [], proposal: { body: bundle, signatures: [] } }, births: {} });

describe("sourceServices", () => {
  it("names the Services the tap's own Source step approves", () => {
    const { bundle, body } = tap(7);

    expect(sourceServices(saved(body, bundle), [posted(bundle)])).toEqual(new Set(["web"]));
  });

  // Catches a decision whose rule was swapped after the tap: the Store would keep a rule every Server refuses.
  it("refuses a Source step the bundle doesn't list", () => {
    const { bundle } = tap(7);
    const swapped = tap(8).body;

    expect(sourceServices(saved(swapped, bundle), [])).toBeNull();
  });

  // Catches a rule from one tap posted with versions from another: each signature checks, but no one tap signed both.
  it("refuses a rule signed in another tap than the versions it comes with", () => {
    const { bundle, body } = tap(7);

    expect(sourceServices(saved(body, bundle), [posted(tap(8).bundle)])).toBeNull();
  });
});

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
