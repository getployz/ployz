import { QueryClient } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { admitDeploy } from "#/modules/config-store/admit-deploy";
import type { DeployPlan } from "./deploy-tap.server";

const read = vi.hoisted(() => vi.fn());
vi.mock("./deploy-tap.functions", () => ({ prepareDeployTapServerFn: read }));

const { deployPlanAhead, deployPlanQueryOptions } = await import("./deploy-plan.queries");

const environment = { project: "shop", environment: "production" };
const planned = (version: string) => ({ kind: "plan", plan: { version }, tap: { kind: "off" } }) as unknown as DeployPlan;

let scope: { queryClient: QueryClient; sessionId: string; userId: string };
const ahead = () => deployPlanQueryOptions("acme", scope, { environment, services: [] });
const press = (version: string | null) => deployPlanAhead(scope, "acme", admitDeploy(environment, "d1", { version }));

beforeEach(() => {
  read.mockReset();
  scope = { queryClient: new QueryClient(), sessionId: "s", userId: "ada" };
});

describe("a Deploy's plan read ahead", () => {
  it("is taken at the press when it plans the review the person acts on", async () => {
    read.mockResolvedValue(planned("4:2:0"));
    await scope.queryClient.prefetchQuery(ahead());
    expect(await press("4:2:0")).toEqual(planned("4:2:0"));
    expect(read).toHaveBeenCalledTimes(1);
  });

  it("is awaited while still on its way, never read twice", async () => {
    let answer: (plan: DeployPlan) => void = () => undefined;
    read.mockReturnValue(new Promise((resolve) => { answer = resolve; }));
    void scope.queryClient.prefetchQuery(ahead());
    const pressed = press("4:2:0");
    answer(planned("4:2:0"));
    expect(await pressed).toEqual(planned("4:2:0"));
    expect(read).toHaveBeenCalledTimes(1);
  });

  it("is passed over when it plans another review, is old, or the press names none", async () => {
    read.mockResolvedValue(planned("4:2:0"));
    await scope.queryClient.prefetchQuery(ahead());
    expect(await press("5:2:0")).toBeNull();
    expect(await press(null)).toBeNull();
    scope.queryClient.setQueryData(ahead().queryKey, planned("4:2:0"), { updatedAt: Date.now() - 31_000 });
    expect(await press("4:2:0")).toBeNull();
    expect(read).toHaveBeenCalledTimes(1);
  });

  it("is never read for a Deploy no one read ahead", async () => {
    expect(await press("4:2:0")).toBeNull();
    expect(read).not.toHaveBeenCalled();
  });
});
