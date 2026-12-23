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
    sendEvent: async (_id: string, again: Requested) => { sent.push(again); },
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
