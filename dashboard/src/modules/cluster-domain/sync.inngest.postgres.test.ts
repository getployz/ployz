import { testConfigEnvironment } from "#/test/config-environment";
import { createPrivateKey, X509Certificate } from "node:crypto";
import type { ContainerObservation, MachineId, PublishCertificateMaterialRequest, RuntimeView, ServiceId } from "@ployz/sdk";
import { InngestTestEngine } from "@inngest/test";
import { ConfigProvider, Effect, Layer } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { reserveClusterDomain } from "#/modules/cluster-domain/cluster-domain.server";
import { type FakeHostedDns, startFakeHostedDns } from "#/modules/cluster-domain/hosted-dns.test-fixture";
import { createScheduleClusterDomainSync, createSyncClusterDomain } from "#/modules/cluster-domain/sync.inngest";
import {
  type PostgresTestHarness,
  startPostgresTestHarness,
} from "#/test/postgres";
import { asTestDouble } from "#/lib/test-double";
import { InngestClient } from "#/modules/inngest/client";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import {
  certificateFixture,
  containerFixture,
  runtimeViewFixture,
  machineFixture,
  machineRowFixture,
} from "#/modules/runtime/runtime-rows.test-fixture";
import { AppConfig } from "#/server/config.server";
import type { Database } from "#/server/database.server";
import { makeInngestEffectRunner, type runInngestEffect } from "#/modules/inngest/run.server";
import { makeSecretEncryption, SecretEncryption } from "#/utils/encrypted-secret.server";
import { withRows } from "#/test/organization-runtime";

const organizationId = "00000000-0000-4000-8000-000000000b01";
const otherOrganizationId = "00000000-0000-4000-8000-000000000b02";
const encryption = makeSecretEncryption("cluster-domain-sync-test-encryption-secret");
const machine = (id: string, public_ip: string | null, accepts_ingress = true, membership = "up") =>
  machineRowFixture({
    machine: machineFixture(id.repeat(32).slice(0, 32), id, { public_ip, accepts_ingress }),
    membership,
  });
const idOf = (id: string) => id.repeat(32).slice(0, 32) as MachineId;
const ingressRunningOn = (...ids: string[]) => ({
  identity: "ployz-system/ingress",
  service_id: "i".repeat(32) as ServiceId,
  containers: ids.map((id) => containerFixture(idOf(id), `ingress-${id}`)),
  hook_containers: [],
});
const inngest = new Inngest({ id: "cluster-domain-sync-test" });
vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });

describe("sync-cluster-domain", () => {
  let harness: PostgresTestHarness;
  let hostedDns: FakeHostedDns;
  /** The runtime frame the stubbed session returns; null means no Cluster is paired. */
  let frame: RuntimeView | null;
  /** A paired Cluster that cannot be reached. */
  let offline: boolean;
  /** Probe answers by address; an absent address refuses the connection. */
  const verify = new Map<string, string>();
  const publishedMaterial: PublishCertificateMaterialRequest[] = [];

  const runEffect = makeInngestEffectRunner(<A, E>(
    operation: Effect.Effect<A, E, Database | AppConfig | SecretEncryption | OrganizationRuntime | InngestClient>,
  ) => {
    const config = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
      env: {
        ...testConfigEnvironment(),
        DATABASE_URL: harness.databaseUrl,
        PLOYZ_HOSTED_DNS_URL: hostedDns.url,
      },
    }))));
    return harness.runEffect(operation.pipe(
      Effect.provideService(SecretEncryption, encryption),
      Effect.provideService(InngestClient, inngest),
      Effect.provideService(OrganizationRuntime, withRows({
        cancel: () => Effect.void, attach: () => Effect.void,
        open: () => Effect.succeed(offline
          ? { status: "unreachable" as const, error: null }
          : frame === null
          ? { status: "no_connection" as const }
          // The sync only reads the first runtime frame.
          : { status: "connected" as const, connected: asTestDouble<PloyzSession>()({
            runtimeRows: () => Effect.succeed(frame),
            publishCertificateMaterial: (request: PublishCertificateMaterialRequest) => Effect.sync(() => { publishedMaterial.push(request); }),
          }) }),
      })),
      Effect.provide(config),
    ));
  }) as typeof runInngestEffect;

  const sync = (id = organizationId) => new InngestTestEngine({
    function: createSyncClusterDomain(new Inngest({ id: "test" }), runEffect),
    events: [{ name: "cluster-domain/sync.requested", data: { organizationId: id } }],
  }).execute();
  const reserve = (id = organizationId) => runEffect(reserveClusterDomain(id));
  const row = async () => (await harness.pool.query(
    `select name, records_synced_at, lease_renewed_at, traffic, checked_at,
            encrypted_certificate_private_key, certificate_chain, certificate_not_after from organization_cluster_domain`,
  )).rows[0] as {
    name: string;
    records_synced_at: Date | null;
    lease_renewed_at: Date;
    traffic: unknown;
    checked_at: Date | null;
    encrypted_certificate_private_key: Parameters<typeof encryption.decrypt>[0] | null;
    certificate_chain: string | null;
    certificate_not_after: Date | null;
  } | undefined;
  const storedCertificate = async () => {
    const stored = await row();
    const key = stored?.encrypted_certificate_private_key;
    const chain = stored?.certificate_chain;
    const notAfter = stored?.certificate_not_after;
    if (!key || !chain || !notAfter) throw new Error("No certificate is stored.");
    return { encryptedKey: key, privateKeyPem: encryption.decrypt(key), chain, notAfter };
  };
  const calls = () => hostedDns.requests.map(({ method, path }) => `${method} ${path}`);

  beforeAll(async () => {
    [harness, hostedDns] = await Promise.all([startPostgresTestHarness(), startFakeHostedDns()]);
    const realFetch = globalThis.fetch;
    vi.spyOn(globalThis, "fetch").mockImplementation((input, init) => {
      const url = new URL(input instanceof Request ? input.url : input);
      if (url.pathname !== "/.ployz-verify") return realFetch(input, init);
      const body = verify.get(url.hostname.replace(/^\[|\]$/gu, ""));
      return body === undefined ? Promise.reject(new TypeError("fetch failed")) : Promise.resolve(new Response(body));
    });
  }, 60_000);

  afterAll(async () => {
    vi.restoreAllMocks();
    await Promise.all([harness?.stop(), hostedDns?.close()]);
  });

  beforeEach(async () => {
    hostedDns.requests.length = 0;
    hostedDns.state.failWith = null;
    hostedDns.state.gone.clear();
    hostedDns.state.certificateFailWith = null;
    hostedDns.state.certificateDays = 90;
    verify.clear();
    publishedMaterial.length = 0;
    frame = null;
    offline = false;
    await harness.pool.query(`
      truncate table organization cascade;
      insert into organization (id, name, slug) values ('${organizationId}', 'Acme', 'acme'), ('${otherOrganizationId}', 'Other', 'other');
    `);
    await reserve();
    hostedDns.requests.length = 0;
  });

  it("skips an Organization with no reserved name and never reserves one", async () => {
    const output = await sync(otherOrganizationId);

    expect(output.result).toEqual({ organizationId: otherOrganizationId, skipped: true });
    expect(calls()).toEqual([]);
  });

  it("publishes the ingress Servers that answer, which renews the lease, and records the check", async () => {
    frame = runtimeViewFixture({
      machines: [
        machine("a", "203.0.113.1"),
        machine("b", "2001:db8::1"),
        machine("c", "198.51.100.7"),
        machine("d", "198.51.100.8", false),
        machine("e", null),
      ],
    });
    verify.set("203.0.113.1", idOf("a"));
    verify.set("2001:db8::1", `${idOf("b")}\n`);
    verify.set("198.51.100.7", idOf("x"));
    verify.set("198.51.100.8", idOf("d"));

    const output = await sync();

    expect(output.error).toBeUndefined();
    expect(output.result).toEqual({
      organizationId,
      name: "acme.ployz.test",
      observed: true,
      recordsPut: true,
      certificateIssued: true,
      certificatePublished: true,
    });
    expect(calls()).toEqual([
      "PUT /domains/acme.ployz.test/records",
      "POST /domains/acme.ployz.test/certificate",
    ]);
    expect(hostedDns.requests[0]).toMatchObject({ authorization: "Bearer token-1", body: { a: ["203.0.113.1"], aaaa: ["2001:db8::1"] } });
    expect(await row()).toMatchObject({
      records_synced_at: expect.any(Date),
      traffic: { kind: "probed", unreachable: [], taken: [{ machineId: idOf("c"), address: "198.51.100.7" }] },
      checked_at: expect.any(Date),
    });
  });

  it.each([
    ["no Cluster is paired", null, "no_servers"],
    ["the Cluster has no Servers", [], "no_servers"],
    ["no ingress Server has a public IP", [machine("a", null), machine("b", "203.0.113.2", false)], "no_public_ip"],
    ["no Server takes web traffic", [machine("a", "203.0.113.1", false), machine("b", "203.0.113.2", false)], "no_servers"],
  ] as const)("records why there is no traffic when %s, renews the lease, and opens no Inbox notification", async (_, machines, kind) => {
    frame = machines === null ? null : runtimeViewFixture({ machines: [...machines] });

    const output = await sync();

    expect(output.result).toMatchObject({ observed: true, recordsPut: false });
    expect(calls()).toEqual(["POST /domains/acme.ployz.test/lease", "POST /domains/acme.ployz.test/certificate"]);
    expect(await row()).toMatchObject({ records_synced_at: null, traffic: { kind }, checked_at: expect.any(Date) });
    expect((await harness.pool.query(`select title from notification where status = 'active'`)).rows).toEqual([]);
  });

  it("leaves a down ingress Server out of the probe and the finding", async () => {
    frame = runtimeViewFixture({
      machines: [machine("a", "203.0.113.1"), machine("b", "203.0.113.2", true, "down"), machine("c", "203.0.113.3", true, "suspect")],
      services: [ingressRunningOn("a", "c")],
    });
    verify.set("203.0.113.1", idOf("a"));
    verify.set("203.0.113.2", idOf("b"));

    const output = await sync();

    expect(output.result).toMatchObject({ observed: true, recordsPut: true });
    expect(hostedDns.requests[0]).toMatchObject({ body: { a: ["203.0.113.1"], aaaa: [] } });
    expect(await row()).toMatchObject({
      traffic: {
        kind: "probed",
        reachable: [{ machineId: idOf("a"), address: "203.0.113.1" }],
        unreachable: [{ machineId: idOf("c"), address: "203.0.113.3" }],
        taken: [],
      },
    });
  });

  it("publishes IPv6-only Servers Cloud can't reach, as unchecked rather than closed", async () => {
    frame = runtimeViewFixture({
      machines: [machine("a", "2001:db8::1"), machine("b", "2001:db8::2")],
      services: [ingressRunningOn("a", "b")],
    });

    const output = await sync();

    expect(output.result).toMatchObject({ observed: true, recordsPut: true });
    expect(hostedDns.requests[0]).toMatchObject({ body: { a: [], aaaa: ["2001:db8::1", "2001:db8::2"] } });
    expect(await row()).toMatchObject({
      records_synced_at: expect.any(Date),
      traffic: {
        kind: "probed",
        reachable: [],
        unreachable: [],
        unchecked: [{ machineId: idOf("a"), address: "2001:db8::1" }, { machineId: idOf("b"), address: "2001:db8::2" }],
      },
    });
  });

  it("leaves an unchecked IPv6 Server out of the records while a checked Server carries traffic", async () => {
    frame = runtimeViewFixture({
      machines: [machine("a", "203.0.113.1"), machine("b", "2001:db8::2")],
      services: [ingressRunningOn("a", "b")],
    });
    verify.set("203.0.113.1", idOf("a"));

    await sync();

    expect(hostedDns.requests[0]).toMatchObject({ body: { a: ["203.0.113.1"], aaaa: [] } });
    expect(await row()).toMatchObject({
      traffic: { kind: "probed", unreachable: [], unchecked: [{ machineId: idOf("b"), address: "2001:db8::2" }] },
    });
  });

  it("keeps the last records when the checked IPv4 Server misses a probe beside an unchecked IPv6 one", async () => {
    frame = runtimeViewFixture({
      machines: [machine("a", "203.0.113.1"), machine("b", "2001:db8::2")],
      services: [ingressRunningOn("a", "b")],
    });
    verify.set("203.0.113.1", idOf("a"));
    await sync();
    hostedDns.requests.length = 0;
    verify.delete("203.0.113.1");

    const output = await sync();

    expect(output.result).toMatchObject({ recordsPut: false });
    expect(calls()).not.toContain("PUT /domains/acme.ployz.test/records");
  });

  it("keeps the last records when an IPv4 Server is down beside an unchecked IPv6 one", async () => {
    frame = runtimeViewFixture({
      machines: [machine("a", "203.0.113.1"), machine("b", "2001:db8::2")],
      services: [ingressRunningOn("a", "b")],
    });
    verify.set("203.0.113.1", idOf("a"));
    await sync();
    hostedDns.requests.length = 0;
    frame = runtimeViewFixture({
      machines: [machine("a", "203.0.113.1", true, "down"), machine("b", "2001:db8::2")],
      services: [ingressRunningOn("a", "b")],
    });

    const output = await sync();

    expect(output.result).toMatchObject({ recordsPut: false });
    expect(calls()).not.toContain("PUT /domains/acme.ployz.test/records");
  });

  it("keeps the last check when the records PUT fails, so a Server traffic still reaches stays named", async () => {
    frame = runtimeViewFixture({ machines: [machine("a", "203.0.113.1"), machine("b", "203.0.113.2")], services: [ingressRunningOn("a", "b")] });
    verify.set("203.0.113.2", idOf("b"));
    await sync();
    const before = await row();
    verify.set("203.0.113.1", idOf("a"));
    verify.delete("203.0.113.2");
    hostedDns.state.failWith = 503;

    const output = await sync();

    expect(output.error).toBeDefined();
    expect(before).toMatchObject({ traffic: { kind: "probed", unreachable: [{ machineId: idOf("a"), address: "203.0.113.1" }] } });
    expect(await row()).toMatchObject({ traffic: before?.traffic, checked_at: before?.checked_at });
  });

  it("records that nothing answers even when renewing the lease fails", async () => {
    frame = runtimeViewFixture({ machines: [machine("a", "203.0.113.1")], services: [ingressRunningOn("a")] });
    verify.set("203.0.113.1", idOf("a"));
    await sync();
    verify.delete("203.0.113.1");
    hostedDns.state.failWith = 503;

    const output = await sync();

    expect(output.error).toBeDefined();
    expect(await row()).toMatchObject({
      traffic: { kind: "probed", reachable: [], unreachable: [{ machineId: idOf("a"), address: "203.0.113.1" }] },
    });
  });

  it("reads every ingress Server down as no Servers", async () => {
    frame = runtimeViewFixture({ machines: [machine("a", "203.0.113.1", true, "down"), machine("b", null)] });
    verify.set("203.0.113.1", idOf("a"));

    const output = await sync();

    expect(output.result).toMatchObject({ observed: true, recordsPut: false });
    expect(await row()).toMatchObject({ traffic: { kind: "no_servers" } });
  });

  it("clears the last finding while the Cluster is offline, and still records the check", async () => {
    frame = runtimeViewFixture({ machines: [] });
    await sync();
    const before = await row();
    offline = true;

    const output = await sync();

    expect(output.result).toMatchObject({ observed: false, recordsPut: false });
    const after = await row();
    expect(before).toMatchObject({ traffic: { kind: "no_servers" } });
    expect(after).toMatchObject({ traffic: null });
    expect(after?.checked_at?.getTime()).toBeGreaterThan(before?.checked_at?.getTime() ?? Infinity);
  });

  it("writes no records with nothing reachable, and still renews the lease", async () => {
    frame = runtimeViewFixture({ machines: [machine("a", "203.0.113.1")], services: [ingressRunningOn("a")] });
    const output = await sync();
    expect(output.result).toMatchObject({ observed: true, recordsPut: false });

    expect(calls()).toEqual([
      "POST /domains/acme.ployz.test/lease",
      "POST /domains/acme.ployz.test/certificate",
    ]);
    expect(await row()).toMatchObject({
      records_synced_at: null,
      traffic: { kind: "probed", unreachable: [{ machineId: idOf("a"), address: "203.0.113.1" }], taken: [] },
    });
  });

  it("names an ingress Server whose Ingress Proxy isn't running, and leaves it out of the records", async () => {
    frame = runtimeViewFixture({
      machines: [machine("a", "203.0.113.1"), machine("b", "203.0.113.2"), machine("c", "203.0.113.3")],
      services: [ingressRunningOn("a", "c")],
    });
    verify.set("203.0.113.1", idOf("a"));

    await sync();

    expect(hostedDns.requests[0]).toMatchObject({ path: "/domains/acme.ployz.test/records", body: { a: ["203.0.113.1"], aaaa: [] } });
    expect(await row()).toMatchObject({
      traffic: {
        kind: "probed",
        unreachable: [{ machineId: idOf("c"), address: "203.0.113.3" }],
        down: [{ machineId: idOf("b"), address: "203.0.113.2", name: "b" }],
      },
    });
  });

  it("calls a Server closed rather than down while its Ingress Proxy is paused or restarting", async () => {
    const at = (id: string, runtime: ContainerObservation["runtime"]) =>
      ({ ...containerFixture(idOf(id), `ingress-${id}`), runtime });
    frame = runtimeViewFixture({
      machines: [machine("a", "203.0.113.1"), machine("b", "203.0.113.2"), machine("c", "203.0.113.3")],
      services: [{
        ...ingressRunningOn(),
        containers: [at("a", { state: "paused" }), at("b", { state: "restarting" }), at("c", { state: "exited", code: 0 })],
      }],
    });

    await sync();

    expect(await row()).toMatchObject({
      traffic: {
        kind: "probed",
        unreachable: [{ machineId: idOf("a"), address: "203.0.113.1" }, { machineId: idOf("b"), address: "203.0.113.2" }],
        down: [{ machineId: idOf("c"), address: "203.0.113.3", name: "c" }],
      },
    });
  });

  it("calls a Server closed rather than down when its containers weren't observed", async () => {
    frame = runtimeViewFixture({
      machines: [machine("a", "203.0.113.1")],
      incomplete: [{ kind: "machine", key: idOf("a") }],
    });

    await sync();

    expect(await row()).toMatchObject({
      traffic: { kind: "probed", unreachable: [{ machineId: idOf("a"), address: "203.0.113.1" }], down: [] },
    });
  });

  it("calls a Server closed rather than down when any container went unobserved", async () => {
    frame = runtimeViewFixture({
      machines: [machine("a", "203.0.113.1")],
      incomplete: [{ kind: "container", key: "c".repeat(64) }],
    });

    await sync();

    expect(await row()).toMatchObject({
      traffic: { kind: "probed", unreachable: [{ machineId: idOf("a"), address: "203.0.113.1" }], down: [] },
    });
  });

  it.each([401, 404, 410])("keeps the name and fails without retrying when Hosted DNS answers %i", async (status) => {
    await sync();
    hostedDns.requests.length = 0;
    hostedDns.state.gone.set("acme.ployz.test", status);

    const output = await sync();

    expect(output.error).toEqual(expect.objectContaining({ stack: expect.stringContaining("NonRetriableError") }));
    expect(calls()).toEqual(["POST /domains/acme.ployz.test/lease"]);
    expect(await row()).toMatchObject({ name: "acme.ployz.test" });
  });

  it("republishes a wildcard the Cluster serves only once a day after its first day, and at once when the Cluster loses it", async () => {
    const serving = runtimeViewFixture({ machines: [], certificates: [certificateFixture("*.acme.ployz.test", { status: "available" })] });
    frame = serving;
    expect((await sync()).result).toMatchObject({ certificateIssued: true, certificatePublished: true });
    const issued = Date.now();
    const later = vi.spyOn(Date, "now").mockReturnValue(issued + 2.5 * 86_400_000);
    expect((await sync()).result).toMatchObject({ certificateIssued: false, certificatePublished: false });
    later.mockReturnValue(issued + 3 * 86_400_000 + 60_000);
    expect((await sync()).result).toMatchObject({ certificateIssued: false, certificatePublished: true });
    later.mockReturnValue(issued + 3.5 * 86_400_000);
    frame = runtimeViewFixture({ machines: [] });
    expect((await sync()).result).toMatchObject({ certificateIssued: false, certificatePublished: true });
    expect(publishedMaterial).toHaveLength(3);
  });

  it("issues the wildcard once, stores its key encrypted, and republishes it to a Cluster that doesn't serve it", async () => {
    frame = runtimeViewFixture({ machines: [] });

    const first = await sync();
    const stored = await storedCertificate();
    const second = await sync();

    expect(first.result).toMatchObject({ certificateIssued: true, certificatePublished: true });
    expect(second.result).toMatchObject({ certificateIssued: false, certificatePublished: true });
    expect(calls().filter((call) => call.endsWith("/certificate"))).toHaveLength(1);
    const request = hostedDns.requests.find(({ path }) => path.endsWith("/certificate"));
    expect(request).toMatchObject({ authorization: "Bearer token-1", body: { csr: expect.stringContaining("BEGIN CERTIFICATE REQUEST") } });

    const leaf = new X509Certificate(stored.chain);
    expect(leaf.checkPrivateKey(createPrivateKey(stored.privateKeyPem))).toBe(true);
    expect(stored.notAfter).toEqual(new Date(leaf.validTo));
    expect(JSON.stringify(stored.encryptedKey)).not.toContain("PRIVATE KEY");
    const material = {
      hostname: "*.acme.ployz.test",
      change: { action: "set", certificate_chain_pem: stored.chain, private_key_pem: stored.privateKeyPem },
    };
    expect(publishedMaterial).toEqual([material, material]);
  });

  it("replaces a wildcard with under 30 days left, and keeps it when Hosted DNS fails", async () => {
    frame = runtimeViewFixture({ machines: [] });
    hostedDns.state.certificateDays = 20;
    await sync();
    const expiring = await storedCertificate();

    hostedDns.state.certificateFailWith = 429;
    const failed = await sync();
    expect(failed.error).toBeUndefined();
    expect(failed.result).toMatchObject({ certificateIssued: false, certificatePublished: true });
    expect((await storedCertificate()).chain).toBe(expiring.chain);
    expect(publishedMaterial.at(-1)?.change).toMatchObject({ certificate_chain_pem: expiring.chain });

    hostedDns.state.certificateFailWith = null;
    hostedDns.state.certificateDays = 90;
    const renewed = await sync();
    expect(renewed.result).toMatchObject({ certificateIssued: true, certificatePublished: true });
    expect((await storedCertificate()).notAfter.getTime()).toBeGreaterThan(expiring.notAfter.getTime());
    expect(calls().filter((call) => call.endsWith("/certificate"))).toHaveLength(3);
  });

  it("the hourly cron requests a sync for every Organization with a Cluster Domain, paired or not", async () => {
    await harness.pool.query(`
      insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_public_key, founder_claim_machine_id, founder_machine_id)
      values ('${otherOrganizationId}', '{}', null, '${idOf("b")}', '${idOf("b")}');
    `);
    const fn = createScheduleClusterDomainSync(new Inngest({ id: "test" }), runEffect);
    expect(fn.opts.triggers).toEqual([{ cron: "TZ=UTC 0 * * * *" }]);

    const output = await new InngestTestEngine({
      function: fn,
      steps: [{ id: "request-cluster-domain-syncs", handler: () => ({ ids: ["event-1"] }) }],
    }).execute();

    expect(output.result).toEqual({ organizationCount: 1 });
    expect(output.ctx.step.sendEvent).toHaveBeenCalledWith("request-cluster-domain-syncs", [
      { name: "cluster-domain/sync.requested", data: { organizationId } },
    ]);
  });
});
