import type { DriveReport, MachineId } from "@ployz/sdk";
import { expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { executeDriveDeploy } from "./drive-deploy.inngest";
import type { DriveResult } from "./drive.server";
import { driveRequested } from "./driver.events";

const asked = {
  organizationId: "org", key: "push:delivery", lane: "org:push:42:main",
  ask: { kind: "push", installationId: 7, repositoryId: 42, repository: "acme/web", branch: "main", commit: "a".repeat(40) },
} as const;

type Requested = ReturnType<typeof driveRequested.create>;
type Step = Parameters<typeof executeDriveDeploy>[0]["step"];

/** Runs the job on `event`, with the drive ending as `result`; how long it slept and the events it sent. */
async function drive(event: Requested, result: DriveResult) {
  const slept: number[] = [];
  const sent: Requested[] = [];
  const step = asTestDouble<Step>()({
    run: async () => result,
    sleep: async (_id: string, ms: number) => { slept.push(ms); },
    sendEvent: async (_id: string, events: Requested | Requested[]) => { sent.push(...[events].flat()); },
  });
  await executeDriveDeploy({ event, step }, () => Promise.reject(new Error("the step answers for the drive")));
  return { slept, sent };
}

it("drives a push again, as a request of its own, each time a read limit made it wait", async () => {
  const events = [driveRequested.create(asked)];
  for (const waitSeconds of [1500, 60]) {
    const { slept, sent } = await drive(events[events.length - 1] as Requested, { waitSeconds });
    expect(slept).toEqual([waitSeconds * 1000]);
    expect(sent).toMatchObject([{ name: "driver/deploy.requested", data: asked }]);
    events.push(...sent);
  }
  // Inngest drops an event whose ID it has seen.
  expect(new Set(events.map((event) => event.id)).size).toBe(3);
  expect(await drive(events[2] as Requested, { skipped: "no_rule" })).toEqual({ slept: [], sent: [] });
});

it("ships a branch's newest commit once a Server holds its signed rule, in the branch's own lane, and not after a plan that failed", async () => {
  const signed = driveRequested.create({
    organizationId: "org", key: "signed:one", lane: "org:signed:one", ask: { kind: "signed_rules", namespace: "shop", specs: [], versions: [], rules: [{}] },
  });
  const [m1, m2] = ["m1" as MachineId, "m2" as MachineId];
  const report = (held: MachineId[], deploys: DriveReport["deploys"] = []): DriveResult => ({ report: {
    rules: [{ rule: "r1", generation: 1, branch: { repository_id: 42, branch: "main" }, held, missed: [{ machine: m2, name: "web-2", message: "didn't answer" }] }], deploys,
  } });
  // One Server missed it: the ones that hold it still ship.
  expect((await drive(signed, report([m1]))).sent).toMatchObject([{ data: { lane: asked.lane, ask: { kind: "head", repositoryId: 42, branch: "main" } } }]);
  expect((await drive(signed, report([]))).sent).toEqual([]);
  expect((await drive(signed, report([m1], [{ namespace: "shop", ended: { status: "refused", message: "no" } }]))).sent).toEqual([]);
});
