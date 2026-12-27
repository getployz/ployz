import type { RequestedServiceSpec } from "@ployz/sdk";
import type { Machine } from "@ployz/sdk/browser";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { signDeploy } from "./deploy-plan";
import { firstBuildFrom } from "./environment-model";
import { Fleet, type LiveNamespace } from "./live-cluster";
import { discardedFrom, type HeldRules, readHeldRules, reviewPush } from "./push-rules";

const CLUSTER = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=";
const NAMESPACE = "shop--prod";
const DIGEST = `sha256:${"1".repeat(64)}`;

/** One Server for each of `answers`, which it gives when asked for its rules. */
const fleet = (...answers: ReadonlyArray<HeldRules["held"] | Error>) => new Fleet(answers.map((answer, index) => ({
  id: String(index + 1).repeat(32), name: `web-${index + 1}`, region: null, problem: null,
  machine: asTestDouble<Machine>()({ call: async () => { if (answer instanceof Error) throw answer; return { rules: answer }; } }),
})), CLUSTER);
const live = (servers: Fleet, runs: ReadonlyArray<string> = ["web"], read: Partial<LiveNamespace> = { complete: true }) => asTestDouble<LiveNamespace>()({
  fleet: servers, installed: [], lastRan: null, unanswered: [], services: runs.map((name) => ({ id: name, name, copies: [] })), ...read,
});
const old = () => Object.assign(new Error("unknown command"), { code: "unsupported" });

const spec = (image: string, greeting: string) => asTestDouble<RequestedServiceSpec>()({
  name: "web", mode: { mode: "replicated", replicas: 1 },
  container: asTestDouble<RequestedServiceSpec["container"]>()({ image, pull_policy: "missing", environment: { GREETING: greeting } }),
});
const added = {
  spec: spec("ployz-build/web:pending", "one"),
  source: { repository: "acme/shop", repository_id: 42, owner_id: 7, branch: "main", root_dir: "/", build: { buildMethod: "dockerfile" as const, dockerfilePath: null, command: null } },
};
const nothing = { namespace: NAMESPACE, specs: [], removals: [], added: [], turnsOn: null, staging: {}, repositories: [] };
/** What `answered` signs, each body riding a bundle a passkey answered. */
const signed = (answered: Extract<Awaited<ReturnType<typeof reviewPush>>, { ok: true }>, specs: ReadonlyArray<RequestedServiceSpec>) =>
  signDeploy({ cluster: CLUSTER, namespace: NAMESPACE, specs, rules: answered.asked }, async (body) => ({ body, signatures: [] }));

describe("reviewPush", () => {
  it("lets go of a Service discarded before it ran, and signs the repository's present name, once settings change", async () => {
    const servers = fleet([]);
    const api = { ...added, spec: { ...added.spec, name: "api" } };
    const both = await reviewPush(live(servers, []), { ...nothing, added: [added, api], staging: { new: [added.spec, api.spec] } }, await readHeldRules(servers));
    if (!both.ok) throw new Error(both.why);
    const holding = fleet((await signed(both, [])).rules);
    const read = async (from: LiveNamespace, staged: ReadonlyArray<RequestedServiceSpec>, removals: ReadonlyArray<string> = []) => {
      const next = await reviewPush(from, {
        ...nothing, specs: [spec(`ployz-build/web@${DIGEST}`, "two")], removals, staging: { new: [...staged] }, repositories: [{ repository_id: 42, repository: "acme/store" }],
      }, await readHeldRules(holding));
      if (!next.ok) throw new Error(next.why);
      const discarded = discardedFrom(next, { removals, added: [] });
      return next.summaries.map(({ source, services }) => ({ source, services: services.map(({ name }) => name), discarded }));
    };

    expect(await read(live(holding), [])).toMatchObject([{ source: { repository: "acme/store", renamed_from: "acme/shop" }, services: ["web"], discarded: ["api"] }]);
    // Its removal is a line of its own.
    expect(await read(live(holding, ["web", "api"]), [], ["api"])).toMatchObject([{ services: ["web"], discarded: [] }]);
    // Still staged, or perhaps on a Server that is off: it wasn't discarded.
    for (const kept of [read(live(holding), [api.spec]), read(live(holding, ["web"], { complete: false }), []),
      read(live(holding, ["web"], { complete: false, lastRan: { names: ["api"], hostnames: [] } }), [])]) {
      expect(await kept).toMatchObject([{ services: ["api", "web"], discarded: [] }]);
    }
  });

  it("signs a covered Service's new settings into its rule, and nothing for one no rule covers", async () => {
    const servers = fleet([], []);
    const first = await reviewPush(live(servers), { ...nothing, added: [added] }, await readHeldRules(servers));
    if (!first.ok) throw new Error(first.why);
    const { rules, versions } = await signed(first, []);
    expect(versions).toEqual([]);
    expect(first.summaries).toMatchObject([{ source: { repository: "acme/shop", branch: "main" }, services: [{ name: "web" }] }]);

    const holding = fleet(rules, rules);
    const built = `ployz-build/web@${DIGEST}`;
    const changed = [spec(built, "two")];
    const next = await reviewPush(live(holding), { ...nothing, specs: changed }, await readHeldRules(holding));
    if (!next.ok) throw new Error(next.why);
    const [renewed] = (await signed(next, changed)).rules;
    expect(renewed?.templates["web" as keyof typeof renewed.templates]?.container.environment).toEqual({ GREETING: "two" });

    const other = [{ ...spec(`nginx@${DIGEST}`, "two"), name: "proxy" as RequestedServiceSpec["name"] }];
    const uncovered = await reviewPush(live(holding), { ...nothing, specs: other }, await readHeldRules(holding));
    expect(uncovered).toMatchObject({ ok: true, summaries: [] });
    expect(uncovered).not.toHaveProperty("asked");
  });

  it("names a Server too old to deploy on push, and refuses only when every one is", async () => {
    const some = fleet([], old());
    expect(await reviewPush(live(some), { ...nothing, added: [added] }, await readHeldRules(some))).toMatchObject({ ok: true, tooOld: ["web-2"] });
    const none = fleet(old(), old());
    expect(await reviewPush(live(none), nothing, await readHeldRules(none))).toMatchObject({ ok: true, summaries: [] });
    expect(await reviewPush(live(none), { ...nothing, added: [added] }, await readHeldRules(none))).toMatchObject({ ok: false });
  });

  it("says to add a Service instead when no Server holds the branch to turn on", async () => {
    const forgot = fleet([], []);
    const refused = await reviewPush(live(forgot), { ...nothing, turnsOn: { rule: "0".repeat(32) } }, await readHeldRules(forgot));
    expect(refused).toMatchObject({ ok: false, why: expect.stringContaining("Add a service from GitHub instead") });
  });

  it("never takes a Server that fails for one that holds no rule", async () => {
    const one = fleet([], new Error("no answer"));
    expect(await reviewPush(live(one), { ...nothing, added: [added] }, await readHeldRules(one))).toMatchObject({ ok: true, silent: ["web-2"] });
    await expect(readHeldRules(fleet(old(), new Error("no answer")))).rejects.toThrow("Try again");
  });
});

it("reads a build that just went live as still building, and an earlier Service's as none", () => {
  const live = { state: "live", commit: "1".repeat(40), reason: null, at: new Date(1_000_000) } as const;
  expect(firstBuildFrom(live, 1_005_000)?.state).toBe("building");
  expect(firstBuildFrom(live, 9_000_000)).toBeNull();
});
