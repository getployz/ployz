import type { PlanView, SavedRule } from "@ployz/sdk";
import { describe, expect, it, vi } from "vitest";
import { StoreRefused } from "#/lib/refusal";
import { asTestDouble } from "#/lib/test-double";
import { type AdmitDeploy, admitDeploy } from "#/modules/config-store/admit-deploy";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { type Answer, type Ask, type DeploySteps, admission, deployWith, prepareDeploy, sendAnswer } from "./deploy-tap";
import { ready, view } from "./rule-view.test-fixture";

const here = { project: "shop", environment: "production" };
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

    expect(prepared.ask.draft.summaries[0]?.source).toMatchObject({ repository: "acme/web", source: { git_ref: "main", commit: COMMIT } });
    expect(prepared.ask.draft.steps[0]?.source).toMatchObject({ repository_id: 11, git_ref: "main", commit: COMMIT });
  });

  it("refuses before any prompt when no commit of its branch is known", async () => {
    expect(await prepareDeploy(admitDeploy(here, "d9"), building([]), async () => ({ ownerId: 7 }))).toEqual({
      kind: "refused", message: "No commit of web's branch is known yet. Try again in a moment.",
    });
  });

  it("makes a Deploy no tap drafts a rule for wait on a person's signature", () => {
    expect(admission({
      plan: { unsigned: [], sources: ["web"] }, servers: ready, source: undefined, covered: new Set(), rule: { kind: "none" },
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
