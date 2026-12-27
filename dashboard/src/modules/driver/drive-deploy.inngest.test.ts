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

/** Runs the job on `event`, with the drive ending as `result`; how long it slept, the events it sent and why it failed. */
async function drive(event: Requested, result: DriveResult | Error) {
  const slept: number[] = [];
  const sent: Requested[] = [];
  const step = asTestDouble<Step>()({
    run: async () => {
      if (result instanceof Error) throw result;
      return result;
    },
    sleep: async (_id: string, ms: number) => { slept.push(ms); },
    sendEvent: async (_id: string, events: Requested | Requested[]) => { sent.push(...[events].flat()); },
  });
  const error = await executeDriveDeploy({ event, step }, () => Promise.reject(new Error("the step answers for the drive")))
    .then(() => undefined, (cause: unknown) => cause);
  return { slept, sent, error };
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
  expect(await drive(events[2] as Requested, { skipped: "no_rule" })).toEqual({ slept: [], sent: [], error: undefined });
});

const [m1, m2] = ["m1" as MachineId, "m2" as MachineId];
const plan = { namespace: "shop", specs: [{ name: "db" }], versions: [{}], shipped: "{}" };
const handOff = (withPlan: boolean, builds?: ReadonlyArray<{ repositoryId: number; branch: string }>) => driveRequested.create({
  organizationId: "org", key: "signed:one", lane: "org:signed:one",
  ask: { kind: "signed_rules", rules: [{}], plan: withPlan ? plan : undefined, builds },
});
/** One Server of two took the rule for main, unless `held` says otherwise. */
const handedOut = (held: MachineId[] = [m1]): DriveResult => ({ report: {
  rules: [{ rule: "r1", generation: 1, branch: { repository_id: 42, branch: "main" }, held, missed: [{ machine: m2, name: "web-2", message: "didn't answer" }] }], deploys: [],
} });
const deployed = (ended: DriveReport["deploys"][number]["ended"]): DriveResult => ({ report: { rules: [], deploys: [{ namespace: "shop", ended }] } });
const headShipped = { data: { lane: asked.lane, ask: { kind: "head", repositoryId: 42, branch: "main" } } };

it("queues the plan signed beside a rule as an ordinary signed drive, once, and ships the branch only after that plan landed", async () => {
  const { sent } = await drive(handOff(true), handedOut());
  const ships = [{ repositoryId: 42, branch: "main" }];
  expect(sent.map((event) => event.data)).toEqual([{ organizationId: "org", key: "signed:one:plan", lane: "org:signed:one", ask: { kind: "signed", ...plan, ships } }]);
  // A run that repeats the send repeats the ID, and Inngest drops the second.
  expect((await drive(handOff(true), handedOut())).sent[0]?.id).toBe(sent[0]?.id);
  expect(sent[0]?.id).not.toBe(handOff(true).id);

  const queued = sent[0] as Requested;
  expect((await drive(queued, deployed({ status: "unchanged", left_behind: [] }))).sent).toMatchObject([headShipped]);
  expect((await drive(queued, deployed({ status: "refused", message: "no" }))).sent).toEqual([]);
});

it("builds nothing for a rule signed again beside new settings, only the branches of Services added from GitHub", async () => {
  for (const withPlan of [true, false]) {
    const branches = (sent: Requested[]) => sent.flatMap(({ data: { ask } }) => ask.kind === "signed" ? (ask.ships ?? []).map(({ branch }) => branch) : ask.kind === "head" ? [ask.branch] : []);
    expect(branches((await drive(handOff(withPlan, []), handedOut())).sent)).toEqual([]);
    expect(branches((await drive(handOff(withPlan, [{ repositoryId: 42, branch: "main" }]), handedOut())).sent)).toEqual(["main"]);
  }
});

it("queues the plan also when no Server took the rule or the hand-out failed, with no branch to ship, and fails the run that failed", async () => {
  const alone = [{ data: { ask: { kind: "signed", ...plan } } }];
  const missed = await drive(handOff(true), handedOut([]));
  expect(missed.sent).toMatchObject(alone);
  expect(missed.sent[0]?.data.ask).not.toHaveProperty("ships");

  const failed = await drive(handOff(true), new Error("rules[0] isn't a rule"));
  expect(failed.sent).toMatchObject(alone);
  expect(failed.sent[0]?.data.ask).not.toHaveProperty("ships");
  expect(failed.error).toMatchObject({ message: "rules[0] isn't a rule" });
});
