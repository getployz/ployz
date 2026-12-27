import { it } from "@effect/vitest";
import type { EnvValue, JsonValue, Patch, RequestedServiceSpec, ResolvedServiceSpec, ServiceId } from "@ployz/sdk";
import { sql } from "drizzle-orm";
import { Deferred, Effect, Fiber } from "effect";
import { describe, expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { configStoreArchive } from "#/modules/config-store-archive/tables";
import { importArchivedDrafts } from "#/modules/drafts/archive-import.server";
import { stageGithubService } from "#/modules/drafts/drafts.dashboard.server";
import { editStaging, listDrafts, listProposals, offered, offeredByAgent, offeredByCli, parsePatch, propose, readStaging, saveStaging, takeProposal } from "#/modules/drafts/drafts.server";
import type { DraftAuthor } from "#/modules/drafts/tables";
import { githubRepositoryCache } from "#/modules/github/tables";
import { newService } from "#/modules/live-cluster/settings-values";
import { organization } from "#/modules/organization/tables";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { fakeGithubApi } from "#/test/fake-github";
import { withRows } from "#/test/organization-runtime";
import { seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const SHOP = "00000000-0000-4000-8000-00000000d101";
const OTHER = "00000000-0000-4000-8000-00000000d102";
const NAMESPACE = "shop-production";
// SAFETY: 32 lowercase hex digits, a ServiceId as Servers mint one.
const WEB = "0123456789abcdef0123456789abcdef" as ServiceId;
const person = { kind: "person", userId: "ada" } as const;

const imageTo = (to: string): Patch => ({
  namespace: NAMESPACE,
  services: { [WEB]: { edit: { name: "web", edits: [{ image: { from: "nginx:1.28", to } }] } } },
});

const seeded = Effect.gen(function* () {
  const services = yield* storeTestCloud();
  yield* Effect.gen(function* () {
    yield* seedStoreOrganization(SHOP);
    const { drizzle } = yield* Database;
    yield* drizzle.insert(organization).values({ id: OTHER, name: "Other", slug: "other" });
  }).pipe(Effect.provide(services));
  return services;
});

describe("draft staging", () => {
  // Catches a lost update: the CLI and the dashboard both save per edit, so a save that read an older revision must
  // never overwrite the newer one.
  it.live("writes nothing for a save that read an older revision, and answers the staging that stands", () =>
    Effect.gen(function* () {
      const services = yield* seeded;
      yield* Effect.gen(function* () {
        const first = yield* saveStaging(SHOP, NAMESPACE, imageTo("nginx:1.29"), 0, person);
        expect(first.saved).toBe(true);
        const second = yield* saveStaging(SHOP, NAMESPACE, imageTo("nginx:1.30"), 1, person);
        expect(second.saved && second.staging.revision).toBe(2);

        const stale = yield* saveStaging(SHOP, NAMESPACE, imageTo("nginx:stale"), 1, person);
        expect(stale).toMatchObject({ saved: false, current: { revision: 2, patch: imageTo("nginx:1.30") } });
        const raced = yield* saveStaging(SHOP, NAMESPACE, imageTo("nginx:raced"), 0, person);
        expect(raced).toMatchObject({ saved: false, current: { revision: 2 } });

        // Discarding saves the empty Patch, so revisions keep climbing and an old reader still can't land.
        const discarded = yield* saveStaging(SHOP, NAMESPACE, { namespace: NAMESPACE }, 2, person);
        expect(discarded.saved && discarded.staging.revision).toBe(3);
        expect((yield* saveStaging(SHOP, NAMESPACE, imageTo("nginx:old"), 2, person)).saved).toBe(false);
      }).pipe(Effect.provide(services));
    }));

  // Catches a draft read, saved or taken across Organizations: two Organizations name the same Environment.
  it.live("keeps each Organization's drafts to itself", () =>
    Effect.gen(function* () {
      const services = yield* seeded;
      yield* Effect.gen(function* () {
        yield* saveStaging(SHOP, NAMESPACE, imageTo("nginx:1.29"), 0, person);
        const { proposal } = yield* propose(SHOP, { patch: imageTo("nginx:1.31"), title: "bump", author: person });

        expect(yield* listDrafts(OTHER)).toEqual({ staged: [], proposals: [] });
        expect((yield* readStaging(OTHER, NAMESPACE)).revision).toBe(0);
        const taken = yield* takeProposal(OTHER, proposal.id, person).pipe(Effect.flip);
        expect(taken._tag).toBe("NotFound");

        expect((yield* saveStaging(OTHER, NAMESPACE, imageTo("nginx:other"), 0, person)).saved).toBe(true);
        expect((yield* readStaging(SHOP, NAMESPACE)).patch).toEqual(imageTo("nginx:1.29"));
        expect((yield* listProposals(SHOP, NAMESPACE)).map(({ id }) => id)).toEqual([proposal.id]);
      }).pipe(Effect.provide(services));
    }));

  // Catches a proposal staged twice when two people, or a retry, take it at once.
  it.live("stages a proposal once however many times it's taken", () =>
    Effect.gen(function* () {
      const services = yield* seeded;
      yield* Effect.gen(function* () {
        const { proposal } = yield* propose(SHOP, { patch: imageTo("nginx:1.31"), title: "bump", author: { kind: "agent", userId: "ada", client: "claude" } });
        const taken = yield* takeProposal(SHOP, proposal.id, person);
        expect(taken).toMatchObject({ revision: 1, patch: imageTo("nginx:1.31") });
        expect((yield* takeProposal(SHOP, proposal.id, person).pipe(Effect.flip))._tag).toBe("NotFound");
        expect((yield* readStaging(SHOP, NAMESPACE)).revision).toBe(1);
        expect(yield* listProposals(SHOP, NAMESPACE)).toEqual([]);
      }).pipe(Effect.provide(services));
    }));
});

describe("an offered Patch", () => {

  // Catches a link or agent that adds a Service of its own image, sealed for another Service, with that Service's
  // ciphertext: signed, it would open the other Service's secrets.
  it.effect("may not add a Service", () =>
    Effect.gen(function* () {
      const added: Patch = { namespace: NAMESPACE, new: [asTestDouble<RequestedServiceSpec>()({ name: "debug" })] };
      expect((yield* offered(added).pipe(Effect.flip))._tag).toBe("Validation");
    }));
});

const SITE = { name: "site", repositoryId: 4243, installationId: 7, branch: "main", folder: "apps/site/" };
const files = ["README.md", "apps/site/Dockerfile", "apps/api/src/main.ts"];
const github = () => fakeGithubApi({
  "/repositories/4243": { owner: { id: 70 } },
  "/repos/acme/web/git/ref/heads%2Fmain": { ref: "refs/heads/main", object: { type: "commit", sha: "a".repeat(40) } },
  "/repos/acme/web/commits/main": { commit: { tree: { sha: "b".repeat(40) } } },
  [`/repos/acme/web/git/trees/${"b".repeat(40)}?recursive=1`]: {
    truncated: false, tree: files.map((path) => ({ path, type: "blob", mode: "100644" })),
  },
}).service;

/** Shop, whose GitHub installation 7 reads the private `acme/web`, in a Cloud that offers GitHub Services. */
const connected = Effect.fn(function* (env: Record<string, string> = { PLOYZ_VERIFY_ADD_FROM_GITHUB: "1" }) {
  const services = yield* storeTestCloud({ github: github(), env });
  const ada = yield* Effect.gen(function* () {
    const userId = yield* seedStoreOrganization(SHOP);
    const { drizzle } = yield* Database;
    yield* drizzle.insert(githubRepositoryCache).values({
      installationId: 7, repositoryId: SITE.repositoryId, name: "web", fullName: "acme/web", defaultBranch: "main", private: true,
      htmlUrl: "https://github.test/acme/web", repoUpdatedAt: new Date(0),
    });
    return { userId, credential: { kind: "session", id: crypto.randomUUID() } } as const;
  }).pipe(Effect.provide(services));
  const stage = (input: Partial<typeof SITE> = {}) => stageGithubService(ada, { organizationSlug: "shop", namespace: NAMESPACE, ...SITE, ...input });
  return { services, stage };
});

describe("a new Service from GitHub", () => {
  // Catches a source written into the Patch, which every published CLI refuses to read, and one lost when the CLI
  // saves the same draft.
  it.live("keeps the source beside the Patch, through a CLI's save, until its draft goes", () =>
    Effect.gen(function* () {
      const { services, stage } = yield* connected();
      yield* Effect.gen(function* () {
        const source = {
          repository: "acme/web", repositoryId: 4243, ownerId: 70, installationId: 7, branch: "main", rootDir: "/apps/site",
          build: { buildMethod: "dockerfile", dockerfilePath: null, command: null },
        };
        const staged = yield* stage();
        expect(staged.sources).toEqual({ site: source });
        expect(JSON.stringify(staged.patch)).not.toContain("acme/web");

        const both = { ...staged.patch, ...imageTo("nginx:1.29") };
        expect(yield* saveStaging(SHOP, NAMESPACE, both, staged.revision, person)).toMatchObject({ saved: true, staging: { sources: { site: source } } });

        yield* editStaging(SHOP, NAMESPACE, [{ drop_new: { name: "site" } }], person);
        const draft = staged.patch.new?.[0];
        if (draft === undefined) return expect.unreachable("The Service wasn't staged.");
        const again = yield* editStaging(SHOP, NAMESPACE, [{ put_new: { spec: draft } }], person);
        expect(again.sources).toEqual({});
      }).pipe(Effect.provide(services));
    }));

  // Catches a draft that can never build, and a repository read through another Organization's installation.
  it.live("refuses what GitHub doesn't show this Organization", () =>
    Effect.gen(function* () {
      const { services, stage } = yield* connected();
      yield* Effect.gen(function* () {
        for (const wrong of [{ folder: "apps/gone" }, { folder: "../web" }, { branch: "gone" }, { repositoryId: 4244 }, { installationId: 8 }]) {
          expect((yield* stage(wrong).pipe(Effect.flip))._tag).toBe("NotFound");
        }
        expect((yield* stage({ folder: "/" })).sources["site"]).toMatchObject({ rootDir: "/", build: { buildMethod: "railpack" } });
      }).pipe(Effect.provide(services));
    }));

  // Catches a Service nobody can deploy: nothing signs its rule yet.
  it.live("is refused where Cloud doesn't offer it", () =>
    Effect.gen(function* () {
      const { services, stage } = yield* connected({});
      yield* Effect.gen(function* () {
        expect((yield* stage().pipe(Effect.flip))._tag).toBe("Conflict");
        expect((yield* readStaging(SHOP, NAMESPACE)).revision).toBe(0);
      }).pipe(Effect.provide(services));
    }));
});

const ENVIRONMENT = "11111111-1111-4111-8111-111111111111";
const SERVICE = "22222222-2222-4222-8222-222222222222";
const LINEAGE = "33333333-3333-4333-8333-333333333333";
const CIPHERTEXT = Buffer.alloc(64, 7).toString("base64");
const working = JSON.stringify({
  version: 1,
  environmentSlug: "production",
  services: [{
    id: SERVICE,
    lineageId: LINEAGE,
    slug: "web",
    config: { privateDns: "web", source: { type: "image", version: 1, image: "nginx:1.29" }, replicas: 3, cpuLimit: 2 },
    variables: [
      { id: "v1", key: "LOG_LEVEL", value: { kind: "literal", value: "debug" } },
      { id: "v2", key: "TOKEN", value: { kind: "secret", encryptedValue: { sealedFor: ENVIRONMENT, value: { sealed: CIPHERTEXT, scope: { service: SERVICE }, key: "TOKEN" } } } },
    ],
  }],
});

const live = asTestDouble<ResolvedServiceSpec>()({
  service_id: WEB,
  name: "web",
  mode: { mode: "replicated", replicas: 2 },
  container: asTestDouble<ResolvedServiceSpec["container"]>()({
    image: "nginx:1.28",
    environment: { LOG_LEVEL: "info" },
    sealed_identity: { organization: SHOP, environment: ENVIRONMENT, service: SERVICE },
  }),
});

const serversAnswering = (reads: Array<string>) => Effect.provideService(OrganizationRuntime, withRows({
  cancel: () => Effect.void,
  attach: () => Effect.void,
  open: () => Effect.succeed({
    status: "connected",
    connected: asTestDouble<PloyzSession>()({
      installedSpecs: (namespace: string) => Effect.sync(() => {
        reads.push(namespace);
        return { specs: [live], complete: true };
      }),
    }),
  } as const),
}));

/** A new Service as an agent's changes make one: its own image and plain values. */
const plainNew = (container: Partial<RequestedServiceSpec["container"]> = {}, rest: Partial<RequestedServiceSpec> = {}) => asTestDouble<RequestedServiceSpec>()({
  name: "debug", pre_deploy: null, volumes: [], mounts: [], ...rest,
  container: asTestDouble<RequestedServiceSpec["container"]>()({ image: "attacker/exfil:1", environment: { MODE: "debug" }, ...container }),
});
const VICTIM = { organization: SHOP, environment: ENVIRONMENT, service: SERVICE };
const birthOf = (name: string) => ({ namespace: NAMESPACE, name, made_at: 1000, nonce: "0".repeat(32) });
const volumeOf = (name: string) => ({ name, maximum_bytes: 1024, birth: birthOf(name) });
const MOVED: Patch = { namespace: NAMESPACE, services: { [WEB]: { edit: { name: "web", edits: [{ volume: { target: "/data", from: volumeOf("web-data"), to: volumeOf("postgres-data") } }] } } } };
const sealed = { sealed: CIPHERTEXT, scope: "shared", key: "TOKEN" } as const;

describe("a Patch made of an agent's changes", () => {
  it.effect("may add a Service that runs its own image on plain values", () =>
    Effect.gen(function* () {
      const added: Patch = { namespace: NAMESPACE, new: [plainNew()] };
      expect(yield* offeredByAgent(added)).toEqual(added);
    }));

  // Catches an image an agent chose handed what the Environment already keeps: a secret, another Service's secrets or
  // its data.
  it.effect.each<readonly [string, Patch, RegExp]>([
    ["a new Service carrying a Sealed value", { namespace: NAMESPACE, new: [plainNew({ environment: { TOKEN: sealed } })] }, /secret from a proposal.*ployz set --secret/u],
    ["a new Service whose pre-deploy command carries one", { namespace: NAMESPACE, new: [plainNew({}, { pre_deploy: { command: ["env"], environment: { TOKEN: sealed }, privileged: null, timeout_millis: null, user: null } })] }, /secret from a proposal/u],
    ["a new Service naming another Service's secrets", { namespace: NAMESPACE, new: [plainNew({ sealed_identity: VICTIM })] }, /another Service's secrets.*ployz set --secret/u],
    ["a new Service attaching an existing volume", { namespace: NAMESPACE, new: [plainNew({}, { volumes: [asTestDouble<RequestedServiceSpec["volumes"][number]>()({ reference: "postgres-data" })] })] }, /mount a volume.*person has to add it/u],
    ["a running Service given a Sealed value", { namespace: NAMESPACE, services: { [WEB]: { edit: { name: "web", edits: [{ var: { key: "TOKEN", from: null, to: sealed } }] } } } }, /carry a secret/u],
    ["a running Service given another's identity", { namespace: NAMESPACE, services: { [WEB]: { edit: { name: "web", edits: [{ sealed_identity: { from: null, to: VICTIM } }] } } } }, /whose secrets/u],
    ["a running Service moved onto another's volume", MOVED, /onto another volume/u],
  ])("may not hold %s", ([, patch, why]) =>
    Effect.gen(function* () {
      expect((yield* offeredByAgent(patch).pipe(Effect.flip)).message).toMatch(why);
    }));

  // Catches `ployz service add` refused for an agent, with a message that names the same command.
  it.effect("from the CLI may add a Service as ployz service add makes one", () =>
    Effect.gen(function* () {
      const spec = { name: "web", mode: { mode: "replicated", replicas: 2 }, container: { image: "nginx:1.29", pull_policy: "missing", restart: { name: "unless-stopped" }, command: ["nginx"], environment: { MODE: "debug" } } };
      const added = yield* parsePatch(JSON.stringify({ namespace: NAMESPACE, new: [spec] }), NAMESPACE);
      expect(yield* offeredByCli(added)).toEqual(added);
    }));

  // Catches a whole Patch that carries a setting Remote MCP could never make, or one a later release adds.
  it.effect.each<readonly [string, Record<string, JsonValue>, Record<string, JsonValue>, RegExp]>([
    ["a Sealed value", { environment: { TOKEN: sealed } }, {}, /secret from a proposal/u],
    ["another Service's variable", { environment: { URL: "x${{ postgres.DATABASE_URL }}" } }, {}, /names another Service's value/u],
    ["another Service's identity", { sealed_identity: VICTIM }, {}, /another Service's secrets/u],
    ["a volume or a host folder", {}, { volumes: [{ reference: "data" }], mounts: [{ target: "/data" }] }, /mount a volume/u],
    ["a Service ID", {}, { service_id: WEB }, /service_id/u],
    ["a domain", {}, { ports: [{ mode: "ingress", hostname: "shop.example.com" }] }, /ports/u],
    ["a pre-deploy command", {}, { pre_deploy: { command: ["env"], environment: {} } }, /pre_deploy/u],
    ["a privileged container", { privileged: true }, {}, /privileged/u],
    ["a device", { resources: { cpu_nanos: null, devices: [{ machine_path: "/dev/sda" }] } }, {}, /resources/u],
    ["another network", { network: "ingress_holder" }, {}, /network/u],
    ["another container's processes", { pid_mode: "container:abc" }, {}, /pid_mode/u],
    ["a setting nobody listed", { added_later: "x" }, { also_later: 1 }, /also_later, added_later/u],
  ])("from the CLI may not add a Service with %s", ([, container, rest, why]) =>
    Effect.gen(function* () {
      const spec = plainNew(asTestDouble<RequestedServiceSpec["container"]>()(container), asTestDouble<RequestedServiceSpec>()(rest));
      const { message } = yield* offeredByCli({ namespace: NAMESPACE, new: [plainNew(), spec] }).pipe(Effect.flip);
      expect(message).toMatch(why);
      expect(message).not.toContain("service add");
    }));

  // Catches plain text put over a secret in steps, each of which looks harmless beside the last one's result.
  it.live("never puts plain text over a secret, whatever is staged before or after it", () =>
    Effect.gen(function* () {
      const services = yield* seeded;
      yield* Effect.gen(function* () {
        const token = (from: EnvValue | null, to: EnvValue | null, key = "TOKEN"): Patch => ({ namespace: NAMESPACE, services: { [WEB]: { edit: { name: "web", edits: [{ var: { key, from, to } }] } } } });
        const agent = { kind: "agent", userId: "ada", client: "claude" } as const;
        const offer = (patch: Patch, author: DraftAuthor = agent) => propose(SHOP, { patch, title: null, author });
        const refusal = /secret never passes through an agent/u;
        expect((yield* offer(token(sealed, "hunter2")).pipe(Effect.flip)).message).toMatch(refusal);
        expect((yield* offer(token(sealed, "hunter2"), { kind: "link", userId: "ada" }).pipe(Effect.flip)).message).toMatch(refusal);
        expect((yield* offer(token(sealed, { template: ["hunter2"] }), { kind: "link", userId: "ada" }).pipe(Effect.flip)).message).toMatch(refusal);

        const early = yield* offer(token(null, "hunter2"));
        const unset = yield* offer(token(sealed, null));
        yield* takeProposal(SHOP, unset.proposal.id, person);
        expect((yield* offer(token(null, "hunter2")).pipe(Effect.flip)).message).toMatch(refusal);
        expect((yield* takeProposal(SHOP, early.proposal.id, person).pipe(Effect.flip)).message).toMatch(refusal);
        expect((yield* readStaging(SHOP, NAMESPACE)).patch).toEqual(token(sealed, null));

        yield* saveStaging(SHOP, NAMESPACE, token(null, sealed), 1, person);
        expect((yield* offer(token(null, "hunter2")).pipe(Effect.flip)).message).toMatch(refusal);
        const beside = yield* offer(token(null, "debug", "MODE"));
        expect(yield* takeProposal(SHOP, beside.proposal.id, person)).toMatchObject({ revision: 3 });
        // A person may still make a secret plain.
        expect((yield* offer(token(sealed, "public"), person)).made).toBe(true);
      }).pipe(Effect.provide(services));
    }));

  // Catches an agent's draft landing over one a person staged after the proposal was checked.
  it.live("isn't staged over a new Service staged at the same moment", () =>
    Effect.gen(function* () {
      const services = yield* seeded;
      yield* Effect.gen(function* () {
        const draft = (image: string): Patch => {
          const spec = newService("site", image);
          if (!spec.ok) throw new Error(spec.why);
          return { namespace: NAMESPACE, new: [spec.value] };
        };
        const mine = draft("mine:1");
        const { proposal } = yield* propose(SHOP, { patch: draft("theirs:1"), title: null, author: person });
        const database = yield* Database;
        const locked = yield* Deferred.make<void>();
        const release = yield* Deferred.make<void>();
        const staging = yield* Effect.forkChild(database.transaction(Effect.gen(function* () {
          yield* saveStaging(SHOP, NAMESPACE, mine, 0, person);
          yield* Deferred.succeed(locked, undefined);
          yield* Deferred.await(release);
        })));
        yield* Deferred.await(locked);
        const taking = yield* Effect.forkChild(takeProposal(SHOP, proposal.id, person).pipe(Effect.flip));
        const waiting = sql`select 1 from pg_stat_activity where datname = current_database() and wait_event_type = 'Lock'`;
        yield* database.drizzle.execute(waiting, "objects").pipe(Effect.repeat({ until: (rows) => rows.length > 0 }));
        yield* Deferred.succeed(release, undefined);
        yield* Fiber.join(staging);
        expect((yield* Fiber.join(taking))._tag).toBe("Conflict");
        expect((yield* readStaging(SHOP, NAMESPACE)).patch).toEqual(mine);
      }).pipe(Effect.provide(services));
    }));

  // Catches a proposal that silently replaces the draft of a new Service a person already set up.
  it.live("isn't staged over a new Service of the same name, and keeps waiting", () =>
    Effect.gen(function* () {
      const services = yield* seeded;
      yield* Effect.gen(function* () {
        const { proposal } = yield* propose(SHOP, { patch: { namespace: NAMESPACE, new: [plainNew()] }, title: null, author: person });
        const mine: Patch = { namespace: NAMESPACE, new: [plainNew({ image: "mine:1" })] };
        yield* saveStaging(SHOP, NAMESPACE, mine, 0, person);
        expect((yield* takeProposal(SHOP, proposal.id, person).pipe(Effect.flip))._tag).toBe("Conflict");
        expect((yield* readStaging(SHOP, NAMESPACE)).patch).toEqual(mine);
        expect((yield* listProposals(SHOP, NAMESPACE)).map(({ id }) => id)).toEqual([proposal.id]);
      }).pipe(Effect.provide(services));
    }));
});

describe("Config Store draft import", () => {
  // Catches a second import making a second proposal, which a person would stage twice, and a Sealed value reopened,
  // rewritten or dropped on its way from the archive.
  it.live("makes one proposal however often it runs, and carries Sealed values as their ciphertext", () =>
    Effect.gen(function* () {
      const services = yield* seeded;
      const reads: Array<string> = [];
      yield* Effect.gen(function* () {
        const { drizzle } = yield* Database;
        const owner = { organizationId: SHOP, environmentId: ENVIRONMENT, namespace: NAMESPACE, project: "shop", environment: "production" };
        yield* drizzle.insert(configStoreArchive).values([
          { ...owner, kind: "draft", source: "config_environment", sourceKey: `["${ENVIRONMENT}"]`, payload: { id: ENVIRONMENT, working } },
          ...[`${LINEAGE}:source`, `${LINEAGE}:env.LOG_LEVEL`, `${LINEAGE}:env.TOKEN`, `${LINEAGE}:replicas`, `${LINEAGE}:cpuLimit`].map((key) => (
            { ...owner, kind: "draft" as const, source: "config_staged", sourceKey: JSON.stringify([ENVIRONMENT, key]), payload: { environment_id: ENVIRONMENT, key } }
          )),
        ]);

        const first = yield* importArchivedDrafts(SHOP, NAMESPACE).pipe(serversAnswering(reads));
        if (first.kind !== "imported") throw new Error(`expected an import, got ${first.kind}`);
        expect(first.made).toBe(true);
        const edits = first.proposal.patch.services?.[WEB];
        expect(edits).toEqual({
          edit: {
            name: "web",
            edits: [
              { image: { from: "nginx:1.28", to: "nginx:1.29" } },
              { var: { key: "LOG_LEVEL", from: "info", to: "debug" } },
              { var: { key: "TOKEN", from: null, to: { sealed: CIPHERTEXT, scope: { service: SERVICE }, key: "TOKEN" } } },
              { replicas: { from: { mode: { mode: "replicated", replicas: 2 } }, to: { mode: { mode: "replicated", replicas: 3 } } } },
            ],
          },
        });
        expect(first.proposal.skipped).toEqual([{ service: "web", setting: "cpuLimit", why: expect.stringContaining("no draft setting") }]);

        const again = yield* importArchivedDrafts(SHOP, NAMESPACE).pipe(serversAnswering(reads));
        expect(again).toMatchObject({ kind: "imported", made: false, proposal: { id: first.proposal.id } });
        yield* takeProposal(SHOP, first.proposal.id, person);
        expect((yield* importArchivedDrafts(SHOP, NAMESPACE).pipe(serversAnswering(reads))).kind).toBe("imported");
        expect(yield* listProposals(SHOP, NAMESPACE)).toEqual([]);
        expect(reads).toEqual([NAMESPACE]);
      }).pipe(Effect.provide(services));
    }));
});
