import type { PlanView, SavedRule } from "@ployz/sdk";
import { autoDeployRuleEndBody } from "@ployz/sdk/authority";
import { afterEach, describe, expect, it, vi } from "vitest";
import { StoreRefused } from "#/lib/refusal";
import { asTestDouble } from "#/lib/test-double";
import { type AdmitDeploy, admitDeploy } from "#/modules/config-store/admit-deploy";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { keepSessionsIn } from "#/modules/passkeys/browser-session";
import { memorySessions } from "#/modules/passkeys/browser-session.test-fixture";
import * as passkeys from "#/modules/passkeys/passkey-statement";
import { admission, type Answer, type Ask, type DeploySteps, deployWith, type PlannedPick, prepareDeploy, sendAnswer, signVersions, withAnswer } from "./deploy-tap";
import { type DeploySource, type DeployTap, outdated, SIGNS_PICK } from "./deploy-tap.server";
import { kept, ready, ruleOf, view } from "./rule-view.test-fixture";

const here = { project: "shop", environment: "production" };

afterEach(() => {
  vi.restoreAllMocks();
});
const plan = (version: string) => async () => ({
  kind: "plan" as const,
  plan: asTestDouble<PlanView>()({ version, namespace: "shop-production", unsigned: [{ service: "postgres", needs: "version" }] }),
  tap: { kind: "off" as const },
});

describe("prepareDeploy", () => {
  it("admits a review bound to a loss and a digest", async () => {
    const command = admitDeploy(here, "d1", { version: "7:3:2.0:ab12#loss-k3x9", acceptVolumeLoss: ["pg-data"] });
    expect(await prepareDeploy(command, plan("7:3:2.0"))).toEqual({ kind: "admit", command, held: null });
  });

  it("admits a Deploy that names no version at the plan it read", async () => {
    const command = admitDeploy(here, "d2");
    expect(await prepareDeploy(command, plan("7:3:2.0"))).toEqual({ kind: "admit", command: { ...command, version: "7:3:2.0" }, held: null });
  });

  it("asks nothing when the plan moved past the review the person read", async () => {
    expect(await prepareDeploy(admitDeploy(here, "d3", { version: "7:3:2.0" }), plan("8:3:2.0"))).toEqual({ kind: "stale" });
  });

  it("signs the automatic deploy rule in the Deploy's own tap when no version needs one", async () => {
    const read = async () => ({ kind: "plan" as const, plan: asTestDouble<PlanView>()({ version: "v1", namespace: "app", unsigned: [] }), tap: ready, source: { kind: "sign" as const, view: view(), unchecked: false } });

    expect(await prepareDeploy(admitDeploy(here, "d4"), read, async () => ({ ownerId: 7 }))).toMatchObject({
      kind: "ask", ask: { services: [], prior: null, draft: { source: { summary: { source: { branch: "main" } } } }, command: { version: "v1" } },
    });
  });

  it("signs only the rule for a new Git Service that reaches data, and no version of it", async () => {
    const read = async () => ({
      kind: "plan" as const, plan: asTestDouble<PlanView>()({ version: "v1", namespace: "app", unsigned: [{ service: "web", needs: "rule" }], target: view().target }),
      tap: ready, source: { kind: "sign" as const, view: view(), unchecked: false },
    });

    expect(await prepareDeploy(admitDeploy(here, "d7"), read, async () => ({ ownerId: 7 }))).toMatchObject({
      kind: "ask", ask: { services: [], draft: { steps: [], source: { summary: { source: { branch: "main" } } } } },
    });
  });

  it("signs a revoked rule again only as the Source step of the Deploy's own tap", async () => {
    const revoked = view({ body: autoDeployRuleEndBody(view(kept()), { rule: ruleOf(kept()), issued_at: 2_000, signer: "passkey" }).body, signatures: [] });
    const read = (source: DeploySource) => async () => ({
      kind: "plan" as const, plan: asTestDouble<PlanView>()({ version: "v1", namespace: "app", unsigned: [{ service: "web", needs: "rule" }], target: revoked.target }),
      tap: ready, source,
    });

    expect(await prepareDeploy(admitDeploy(here, "d8"), read({ kind: "sign", view: revoked, unchecked: false, on: { repository_id: 11, branch: "main" } }), async () => ({ ownerId: 7 }))).toMatchObject({
      kind: "ask", ask: { prior: { generation: 2 }, draft: { source: { summary: { generation: 3, ended: false, source: { branch: "main" } } } } },
    });
    expect(await prepareDeploy(admitDeploy(here, "d9"), read({ kind: "sign", view: revoked, unchecked: false }), async () => ({ ownerId: 7 }))).toMatchObject({ kind: "admit" });
  });

  it("deploys without the rule and says why when GitHub can't name its owner", async () => {
    const read = async () => ({ kind: "plan" as const, plan: asTestDouble<PlanView>()({ version: "v1", namespace: "app", unsigned: [] }), tap: ready, source: { kind: "sign" as const, view: view(), unchecked: false } });
    const command = admitDeploy(here, "d5");

    expect(await prepareDeploy(command, read, async () => ({ problem: "Couldn't read acme/web on GitHub." }))).toEqual({
      kind: "admit", command: { ...command, version: "v1" }, held: { reason: "Couldn't read acme/web on GitHub.", unchecked: false },
    });
  });
});

describe("a Git Service no rule covers", () => {
  const COMMIT = "0123456789abcdef0123456789abcdef01234567";
  const building = (commits: { source: ReturnType<typeof view>["sources"][number]; commit: string }[]) => async () => ({
    kind: "plan" as const,
    plan: asTestDouble<PlanView>()({ version: "v1", namespace: "app", unsigned: [], sources: ["web"], target: view().target }),
    tap: ready, commits,
  });

  it("is signed as the latest commit of its branch", async () => {
    const commits = view().sources.map((source) => ({ source, commit: COMMIT }));
    const prepared = await prepareDeploy(admitDeploy(here, "d8"), building(commits), async () => ({ ownerId: 7 }));
    if (prepared.kind !== "ask") throw new Error(`asked: ${prepared.kind}`);

    expect(prepared.ask.draft?.summaries[0]?.source).toMatchObject({ repository: "acme/web", source: { git_ref: "main", commit: COMMIT } });
    expect(prepared.ask.draft?.steps[0]?.source).toMatchObject({ repository_id: 11, git_ref: "main", commit: COMMIT });
  });

  it("refuses before any prompt when no commit of its branch is known", async () => {
    expect(await prepareDeploy(admitDeploy(here, "d9"), building([]), async () => ({ ownerId: 7 }))).toEqual({
      kind: "refused", message: "No commit of web's branch is known yet. Try again in a moment.",
    });
  });

  it("makes a Deploy no tap drafts a rule for wait on a person's signature", () => {
    expect(admission({
      plan: { unsigned: [], sources: ["web"] }, servers: ready, source: undefined, covered: new Set(), carriedPickBuilders: new Set(), rule: { kind: "none" },
    })).toMatchObject({ kind: "ask" });
  });
});

describe("deployWith", () => {
  it("sends a confirmed retry with the rule answered for its review, even once a fresh plan needs none", async () => {
    const answer: Answer = { versions: [], rule: asTestDouble<SavedRule>()({ prior: { rule: "9".repeat(32), generation: 3 } }) };
    const command = admitDeploy(here, "d6", { version: "v1" });
    const ask = asTestDouble<Ask>()({ command, plan: "v1", held: null });
    const sent: AdmitDeploy[] = [];
    const steps: DeploySteps = {
      answered: { current: null },
      commit: async (deploy) => {
        sent.push(deploy);
        if (sent.length === 1) throw new StoreRefused({ code: "confirmation_required", message: "Deletes data", details: null });
      },
      // The kept rule ended between the tap and the confirmation: a fresh plan signs nothing.
      prepare: vi.fn().mockResolvedValueOnce({ kind: "ask", ask }).mockResolvedValue({ kind: "admit", command, held: null }),
      ask: (asked, handles) => sendAnswer(steps, asked.command, { plan: asked.plan, place: environmentKey(here), answer, held: null }, handles),
      stale: async () => new Error("stale"),
      refused: () => new Error("refused"),
      held: vi.fn(),
    };

    await expect(deployWith(steps, command, ["confirmation_required"])).rejects.toBeInstanceOf(StoreRefused);
    const confirmed = admitDeploy(here, "d6", { version: "v1#loss-k3x9", acceptVolumeLoss: ["pg-data"] });
    await deployWith(steps, confirmed, ["confirmation_required"]);

    expect(sent[1]).toEqual({ ...confirmed, versions: [], rule: answer.rule });
  });
});

describe("a picked commit", () => {
  const commit = "3f2a91c8e0b4d7a6c5f1e2d3b4a5968778695a4b";
  const pick = (signs: boolean): PlannedPick => ({
    builder_service: "web", commit, running: "9c1d0e47a2b3c4d5e6f708192a3b4c5d6e7f8091", run_services: ["web"], signs, refresh: false, auto_deploy: true,
  });
  const picked = { ...admitDeploy(here, "p1", { services: ["web"] }), at: { web: commit } };
  const read = (signs: boolean, gate: DeployTap = ready) => async () => ({
    kind: "plan" as const,
    plan: asTestDouble<PlanView>()({ version: "v1", namespace: "app", unsigned: [], target: view().target, picks: [pick(signs)] }),
    tap: gate, source: { kind: "sign" as const, view: view(kept()), unchecked: false },
  });

  it("is refused before any prompt when a Server can't check a pick", async () => {
    const older = { name: "fra-1", runtime: { device_enforcement: true, capabilities: SIGNS_PICK.slice(0, -1) } };
    expect(outdated([older], SIGNS_PICK)).toBe("fra-1");
    expect(outdated([{ ...older, runtime: { ...older.runtime, capabilities: SIGNS_PICK } }], SIGNS_PICK)).toBeNull();
    const prompt = vi.spyOn(passkeys, "signWithPasskey");
    const refused = { kind: "refused" as const, message: "Upgrade fra-1 first. Its ployz can't check your passkey." };

    expect(await prepareDeploy(picked, read(true, refused), async () => ({ ownerId: 7 }))).toEqual(refused);
    expect(prompt).not.toHaveBeenCalled();
  });

  it("signs a pick that signs into the Deploy's selected, after the kept rule", async () => {
    const prepared = await prepareDeploy(picked, read(true), async () => ({ ownerId: 7 }));
    if (prepared.kind !== "ask") throw new Error(`expected an ask, got ${prepared.kind}`);
    expect(prepared.ask.draft?.source).toBeUndefined();
    expect(prepared.ask.draft?.selected).toMatchObject([{ commit, builder_service: "web", run_services: ["web"] }]);
    vi.spyOn(passkeys, "signWithPasskey").mockResolvedValue({ body: prepared.ask.draft?.bundle ?? "", signatures: [] });

    const sent = withAnswer(prepared.ask.command, await signVersions(prepared.ask));

    expect(sent.at).toEqual({ web: commit });
    expect(sent.selected).toEqual([{ body: prepared.ask.draft?.selected?.[0]?.body, signatures: [], proposal: { body: prepared.ask.draft?.bundle, signatures: [] } }]);
    expect(JSON.parse(sent.selected?.[0]?.body ?? "{}")).toMatchObject({ commit, builder_service: "web", run_services: ["web"] });
  });

  it("admits a pick that signs nothing with its commit and no prompt", async () => {
    const prompt = vi.spyOn(passkeys, "signWithPasskey");

    expect(await prepareDeploy(picked, read(false), async () => ({ ownerId: 7 }))).toEqual({
      kind: "admit", command: { ...picked, version: "v1" }, held: null,
    });
    expect(prompt).not.toHaveBeenCalled();
  });

  it("asks a person for a pick that signs, and not for one already signed", () => {
    const plan = { unsigned: [], picks: [pick(true)] };
    const servers = ready;
    expect(admission({ plan, servers, source: undefined, covered: new Set(), carriedPickBuilders: new Set(), rule: { kind: "none" } })).toMatchObject({ kind: "ask" });
    expect(admission({ plan, servers, source: undefined, covered: new Set(), carriedPickBuilders: new Set(["web"]), rule: { kind: "none" } })).toMatchObject({ kind: "admit" });
    expect(admission({ plan: { unsigned: [], picks: [pick(false)] }, servers, source: undefined, covered: new Set(), carriedPickBuilders: new Set(), rule: { kind: "none" } }))
      .toMatchObject({ kind: "admit" });
  });
});

describe("a deploy in a session", () => {
  const owner = { user: "ada", organization: "acme" };
  const COMMIT = "0123456789abcdef0123456789abcdef01234567";
  const versionsOnly = async () => ({
    kind: "plan" as const,
    plan: asTestDouble<PlanView>()({ version: "v1", namespace: "app", unsigned: [], sources: ["web"], target: view().target }),
    tap: ready, commits: view().sources.map((source) => ({ source, commit: COMMIT })),
  });
  const withRule = async () => ({
    kind: "plan" as const, plan: asTestDouble<PlanView>()({ version: "v1", namespace: "app", unsigned: [] }), tap: ready,
    source: { kind: "sign" as const, view: view(), unchecked: false },
  });
  const asked = async (read: typeof versionsOnly | typeof withRule, id: string) => {
    const prepared = await prepareDeploy(admitDeploy(here, id), read, async () => ({ ownerId: 7 }), Date.now() - 60_000);
    if (prepared.kind !== "ask") throw new Error(`asked: ${prepared.kind}`);
    return prepared.ask;
  };

  it("asks the passkey once to start it, then deploys again with no prompt, and a deploy carrying the rule still asks", async () => {
    const restore = keepSessionsIn(memorySessions());
    const prompt = vi.spyOn(passkeys, "signWithPasskey").mockImplementation(async (body) => ({ body, signatures: [], assertions: [] }));
    try {
      const first = await signVersions(await asked(versionsOnly, "s1"), owner);
      expect(prompt.mock.calls.map(([, purpose]) => purpose)).toEqual(["session"]);
      expect(first.versions[0]?.statement.proposal?.session).toBeDefined();
      expect(JSON.parse(first.versions[0]?.statement.body ?? "{}")).toMatchObject({ signer: "session" });
      const issued = (signed: { body: string } | undefined) => (JSON.parse(signed?.body ?? "{}") as { issued_at: number }).issued_at;
      const bundle = first.versions[0]?.statement.proposal;
      expect(issued(bundle)).toBeGreaterThanOrEqual(issued(bundle?.session));

      await signVersions(await asked(versionsOnly, "s2"), owner);
      expect(prompt).toHaveBeenCalledTimes(1);

      const rule = await asked(withRule, "s3");
      expect(rule.inSession).toBeNull();
      const answer = await signVersions(rule, owner);
      expect(prompt.mock.calls.map(([, purpose]) => purpose)).toEqual(["session", "workflow"]);
      expect(answer.rule?.rule.proposal?.session).toBeUndefined();
    } finally {
      restore();
    }
  });
});
