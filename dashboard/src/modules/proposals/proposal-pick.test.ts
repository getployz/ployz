import type { PlanView } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { admitDeploy } from "#/modules/config-store/admit-deploy";
import { prepareDeploy } from "#/modules/deploy-approval/deploy-tap";
import { kept, ready, view } from "#/modules/deploy-approval/rule-view.test-fixture";
import type { DeployStep } from "./proposal";
import { proposalStatement, statementOperation } from "./proposal-statement";

describe("an agent's pick, approved", () => {
  it("drafts a Selected step bound to the proposal's operation from the plan read at approval", async () => {
    const commit = "3f2a91c8e0b4d7a6c5f1e2d3b4a5968778695a4b";
    const command = { ...admitDeploy({ project: "shop", environment: "production" }, "d1", { services: ["web"], version: "v1" }), at: { web: commit } };
    const steps: DeployStep[] = [{ verb: "deploy", deploy: { command, asked: "digest" } }];
    const operation = await statementOperation(await proposalStatement({ id: "p1", steps }));
    const read = async () => ({
      kind: "plan" as const,
      plan: asTestDouble<PlanView>()({
        version: "v1", namespace: "app", unsigned: [], target: view().target,
        picks: [{ builder_service: "web", commit, running: null, run_services: ["web"], signs: true, refresh: false, auto_deploy: false }],
      }),
      tap: ready, source: { kind: "sign" as const, view: view(kept()), unchecked: false },
    });

    const prepared = await prepareDeploy(command, read, async () => ({ ownerId: 7 }), 1_000, operation);

    if (prepared.kind !== "ask" || prepared.ask.draft === null) throw new Error(`expected a draft, got ${prepared.kind}`);
    const { bundle, selected = [] } = prepared.ask.draft;
    expect(selected).toHaveLength(1);
    const step = JSON.parse(selected[0]?.body ?? "{}");
    expect(step).toMatchObject({ commit, builder_service: "web", run_services: ["web"], proposal: { operation } });
    expect(JSON.parse(bundle)).toMatchObject({ operation, steps: [{ index: step.proposal.index, kind: "source" }] });
  });
});
