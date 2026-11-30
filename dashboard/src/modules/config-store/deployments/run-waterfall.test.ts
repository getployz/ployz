import type { ContainerId, DeploymentView, MachineId, NodeOutcome, ServerRow } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { machineId } from "#/test/ids";
import { makeRunGraph } from "./run-graph";
import { makeRunWaterfall, terminalMessage } from "./run-waterfall";

const at = { machine_id: machineId("1"), server: "s001", started_at: 100, finished_at: 120, history: null };
const done: ServerRow = { ...at, state: "completed" };
const service = (name: string, rows: ServerRow[], outcome: NodeOutcome["outcome"] = "deployed"): NodeOutcome =>
  ({ type: "service", id: `${name}-id`, name, outcome, rows });
const deployment = (fields: Partial<DeploymentView>) => asTestDouble<DeploymentView>()({
  id: "d1", status: "applied", in_flight: false, started_at: 100, admitted_at: 99, ended_at: 200, builds: [], nodes: [],
  runtime_names: {}, preview: null, warnings: [], steps: [], outcome: null, ...fields,
});
const waterfall = (view: DeploymentView) => makeRunWaterfall(view, makeRunGraph(view), 300);

describe("run waterfall", () => {
  it("puts each warning on the row it is about and nowhere else", () => {
    const view = deployment({
      nodes: [service("w093", [done]), service("w011", [done])],
      preview: asTestDouble<NonNullable<DeploymentView["preview"]>>()({
        depths: {}, dependencies: [],
        warnings: [{
          type: "observation_failed", gap: { machine_name: "s007", reason: "failed" }, kind: "container",
          machine_id: asTestDouble<MachineId>()("m7"), message: "target Machine RPC timed out",
        }],
      }),
      steps: [{ name: "planning", started_at: 101_000, ended_at: 113_000 }],
      warnings: [{
        warning: {
          type: "left_running", service: "shop/w093", container_id: asTestDouble<ContainerId>()("8aa502c40fb7d1e3"),
          machine: "s002", reason: "s002 did not answer",
        },
      }],
    });
    const rows = waterfall(view).rows;
    expect(rows.map(({ name, group, warnings }) => ({ name, group, warnings }))).toEqual([
      { name: "s007", group: "problems", warnings: ["Didn't answer, so this deployment put nothing new on it: target Machine RPC timed out"] },
      { name: "w093", group: "problems", warnings: ["w093 copy 8aa502c40fb7 left running on s002 (s002 did not answer). The next full deploy cleans it up"] },
      { name: "w011", group: "done", warnings: [] },
    ]);
    // Skipped from the end of planning to the end of the run.
    expect(rows[0]?.bar).toEqual({ start: 13, end: 100, open: false, light: "gap" });
  });

  it("says each finding once on its row, however often the plan and the run repeat it", () => {
    const machine_id = asTestDouble<MachineId>()("m3");
    const down = (kind: "container" | "volume") => ({ type: "observation_omitted" as const, gap: { machine_name: "s003", reason: "down" as const }, kind, machine_id });
    const view = deployment({
      nodes: [service("web", [done])],
      preview: asTestDouble<NonNullable<DeploymentView["preview"]>>()({
        depths: {}, dependencies: [],
        warnings: [down("container"), down("volume"), { type: "mixed_after_return", machine: "s003" }, { type: "unbudgeted_disk_usage" }],
        waiting: [{ service: "web", regions: { syd: { waiting: 2, outdated: 0 } }, error: { code: "conflict", message: "no Server in syd", details: {} } }],
      }),
      warnings: [{ warning: { type: "mixed_after_return", machine: "s003" } }, { service: "web", variable: "TOKEN" }],
    });
    expect(waterfall(view).rows.map(({ name, warnings }) => [name, warnings])).toEqual([
      ["Deployment", ["Volumes have their disk set aside, but image pulls and app writes may need more"]],
      ["s003", ["Down, so this deployment couldn't check it or put anything new on it", expect.stringMatching(/^If s003 restarts /)]],
      ["web", ["TOKEN not set in web", "2 replicas waiting: no Server in syd"]],
    ]);
  });

  it("keeps every finding: on the Server or Service it names, else on the Deployment", () => {
    const view = deployment({
      nodes: [service("web", [done])],
      runtime_names: { web: "web" },
      preview: asTestDouble<NonNullable<DeploymentView["preview"]>>()({
        depths: {}, dependencies: [],
        warnings: [
          { type: "storage_headroom", machine_id: machineId("1"), remaining_bytes: 512 * 2 ** 20 },
          { type: "storage_observation_unknown", machine_id: machineId("9") },
          { type: "skipped_dependency_health", dependent: "shop/web", dependency: "shop/db" },
          { type: "ingress_hostname", message: "shop.example.com doesn't point at this Cluster." },
        ],
      }),
      warnings: [{ warning: { type: "not_in_store", service: "shop/legacy" } }],
    });
    expect(waterfall(view).rows.map(({ kind, name, warnings }) => [kind, name, warnings])).toEqual([
      ["deployment", "Deployment", [
        `${machineId("9")} didn't report its storage, so this deployment put no Managed volume on it`,
        "legacy runs here but isn't in this Environment. A full deploy without --no-prune removes it",
      ]],
      ["ingress", "Ingress", ["shop.example.com doesn't point at this Cluster"]],
      ["server", "s001", ["Only 512 MiB of disk left on s001 after Volumes and the OS reserve"]],
      ["node", "web", ["web started without waiting for db to be healthy"]],
    ]);
  });

  it("queues a pending node until a Server runs it, and keeps it running until the Deployment records it", () => {
    const view = deployment({
      status: "running", in_flight: true, ended_at: null,
      nodes: [
        service("a", [{ ...at, finished_at: null, state: "running", phase: "starting", serving: false }], "pending"),
        service("b", [{ ...at, started_at: null, finished_at: null, state: "pending" }], "pending"),
        service("c", [done], "pending"),
      ],
    });
    expect(waterfall(view).rows.map(({ name, group, label }) => [name, group, label])).toEqual([
      ["a", "running", "Starting on s001"], ["c", "running", "Done on s001, finishing up"], ["b", "queued", "Queued"],
    ]);
  });

  it("says nothing retries a failed Deployment, and waits for the Server that stopped answering", () => {
    const view = deployment({
      status: "failed",
      outcome: { type: "executed", summary: {}, reason: "Server s009 did not answer during create Container", cause: [], services: [] },
      nodes: [service("w047", [{ ...at, server: "s009", state: "failed", reason: "Server s009 did not answer during create Container", cause: [], step: "create", log: null, unanswered: true }], "failed")],
    });
    expect(terminalMessage(view, makeRunGraph(view))).toEqual({
      title: "Server s009 did not answer during create Container",
      next: "Nothing retries it. Redeploy once s009 answers.",
    });
    expect(terminalMessage({ ...view, status: "applied" }, makeRunGraph(view))).toBeNull();
  });
});
