import type { PlanView } from "@ployz/sdk";
import { QueryClient } from "@tanstack/react-query";
import { beforeEach, describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { admitDeploy } from "#/modules/config-store/admit-deploy";
import { deployPlanQueryOptions, freshPlanAheadOrNull } from "./deploy-plan.queries";
import type { DeployPlan } from "./deploy-tap.server";

const environment = { project: "shop", environment: "production" };
const planned = (version: string): DeployPlan => ({ kind: "plan", plan: asTestDouble<PlanView>()({ version }), tap: { kind: "off" } });

let scope = { queryClient: new QueryClient(), sessionId: "s", userId: "ada" };
let reads = 0;
const key = () => deployPlanQueryOptions("acme", scope, { environment, services: [] }).queryKey;
const readAhead = (answer: Promise<DeployPlan>) => scope.queryClient.prefetchQuery({ queryKey: key(), queryFn: () => { reads += 1; return answer; }, staleTime: 30_000 });
const press = (version: string | null) => freshPlanAheadOrNull(scope, "acme", admitDeploy(environment, "d1", { version }));

beforeEach(() => {
  scope = { queryClient: new QueryClient(), sessionId: "s", userId: "ada" };
  reads = 0;
});

describe("a Deploy's plan read ahead", () => {
  it("is taken at the press when it plans the review the person acts on", async () => {
    await readAhead(Promise.resolve(planned("4:2:0")));
    expect(await press("4:2:0")).toEqual(planned("4:2:0"));
    expect(reads).toBe(1);
  });

  it("is awaited while still on its way, never read twice", async () => {
    let resolve: (plan: DeployPlan) => void = () => undefined;
    const promise = new Promise<DeployPlan>((settle) => { resolve = settle; });
    void readAhead(promise);
    const pressed = press("4:2:0");
    resolve(planned("4:2:0"));
    expect(await pressed).toEqual(planned("4:2:0"));
    expect(reads).toBe(1);
  });

  it("awaits a reread on its way when the plan it holds names an older review", async () => {
    await readAhead(Promise.resolve(planned("4:2:0")));
    let resolve: (plan: DeployPlan) => void = () => undefined;
    const reread = new Promise<DeployPlan>((settle) => { resolve = settle; });
    void scope.queryClient.fetchQuery({ queryKey: key(), queryFn: () => { reads += 1; return reread; }, staleTime: 0 });
    const pressed = press("5:2:0");
    resolve(planned("5:2:0"));
    expect(await pressed).toEqual(planned("5:2:0"));
    expect(reads).toBe(2);
  });

  it("is passed over when it plans another review, is old, or the press names none", async () => {
    await readAhead(Promise.resolve(planned("4:2:0")));
    expect(await press("5:2:0")).toBeNull();
    expect(await press(null)).toBeNull();
    scope.queryClient.setQueryData(key(), planned("4:2:0"), { updatedAt: Date.now() - 31_000 });
    expect(await press("4:2:0")).toBeNull();
    expect(reads).toBe(1);
  });

  it("is never read for a Deploy no one read ahead", async () => {
    expect(await press("4:2:0")).toBeNull();
  });
});
