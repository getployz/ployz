import type { DeploymentSummary, Staged, StagedBy } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { type Asker, standing } from "./deploy-ask";

const claude: Asker = { user: "u1", client: "Claude Code", via: "local_mcp" };
const asClaude: StagedBy = { user: "u1", name: "Ada", agent: { client: "Claude Code", via: "local_mcp" } };
const asAda: StagedBy = { user: "u1", name: "Ada" };
const row = (key: string, by: StagedBy, at: number): Staged => ({ key, path: `web.${key}`, by, at });
const deployment = (id: string, at: number, staged: StagedBy[] = [], number: number | null = at) =>
  asTestDouble<DeploymentSummary>()({ id, number, admitted_by: "Ada", admitted_at: at, staged_by: staged });
const ask = (keys: string[], upload = false, after: number | null = 100) => ({ id: "ask", keys: keys.map((key) => ({ key, at: 100 })), asker: claude, after, upload });
const before = deployment("d0", 100, [asClaude]);

describe("where an agent's ask stands", () => {
  it.each([
    ["its rows still staged under its name wait", ask(["a", "b"]), [row("a", asClaude, 100), row("b", asClaude, 100)], [], { status: "waiting", count: 2 }],
    ["a Deployment that shipped its rows settles it", ask(["a"]), [], [deployment("d1", 150, [asClaude]), before], { status: "deployed", deployment: { id: "d1" } }],
    ["a Deployment still running settles it, though its rows still show", ask(["a"]), [row("a", asClaude, 100)], [deployment("d1", 150, [asClaude]), before], { status: "deployed", deployment: { id: "d1" } }],
    ["a Deployment from before it asked doesn't, though in the same second", ask(["a"]), [row("a", asClaude, 100)], [before], { status: "waiting", count: 1 }],
    ["the first Deployment there is settles an ask made before any", ask([], false, null), [row("x", asAda, 90)], [deployment("d1", 100, [asAda])], { status: "deployed", deployment: { id: "d1" } }],
    ["a Deployment that shipped none of the agent's rows doesn't", ask(["a"]), [row("a", asClaude, 100)], [deployment("d1", 150, [asAda])], { status: "waiting", count: 1 }],
    ["rows gone with no Deployment were discarded", ask(["a"]), [], [], { status: "discarded", by: null }],
    ["a row the person wrote over was taken by them", ask(["a"]), [row("a", asAda, 120)], [], { status: "discarded", by: "Ada", at: 120 }],
    ["a Deployment under its own ID settles an upload", ask([], true), [], [deployment("ask", 150)], { status: "deployed", deployment: { id: "ask" } }],
    ["an upload waits through another Deployment", ask([], true), [], [deployment("d1", 150, [asAda])], { status: "waiting", count: 0 }],
    ["an ask for others' changes ships with the next Deployment", ask([]), [row("x", asAda, 90)], [deployment("d1", 150, [asAda])], { status: "deployed", deployment: { id: "d1" } }],
    ["an ask for others' changes waits while they're staged", ask([]), [row("x", asAda, 90)], [before], { status: "waiting", count: 0 }],
    ["a CI hold promoted above a later Deployment doesn't hide it", ask(["a"]), [], [deployment("hold", 160, [asAda], 170), deployment("d1", 150, [asClaude]), before], { status: "deployed", deployment: { id: "d1" } }],
    ["a hold not yet numbered doesn't settle an ask for others' changes", ask([]), [row("x", asAda, 90)], [deployment("hold", 150, [asAda], null), before], { status: "waiting", count: 0 }],
    ["an ask for others' changes ends once nothing is left to deploy", ask([]), [], [], { status: "discarded", by: null }],
  ] as const)("%s", (_, asked, staged, deployments, expected) => {
    expect(standing(asked, staged, deployments, staged.length)).toMatchObject(expected);
  });
});
