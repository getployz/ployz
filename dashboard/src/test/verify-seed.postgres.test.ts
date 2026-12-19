import { it } from "@effect/vitest";
import { Effect } from "effect";
import { expect, vi } from "vitest";
import { startFakeHostedDns } from "#/modules/cluster-domain/hosted-dns.test-fixture";
import { storeTestCloud } from "#/test/store-cloud";
import { seed } from "../../scripts/verify/seed";

it.live.each(["0", "kin"])("the verify dashboard's seed signs everyone in to Ada's Organization with PLOYZ_VERIFY_RUNTIME=%s", (runtime) =>
  Effect.gen(function* () {
    const hostedDns = yield* Effect.acquireRelease(Effect.promise(startFakeHostedDns), (fake) => Effect.promise(() => fake.close()));
    vi.stubEnv("BETTER_AUTH_SECRET", "verify-seed-secret");
    vi.stubEnv("VERIFY_SESSION_TOKEN", "verify-seed-session");
    vi.stubEnv("PLOYZ_VERIFY_RUNTIME", runtime);
    vi.stubEnv("VERIFY_REAL_SERVERS", "0");
    vi.stubEnv("PLOYZ_VERIFY_GITHUB_ORIGIN", "");
    yield* Effect.addFinalizer(() => Effect.sync(() => vi.unstubAllEnvs()));
    const cloud = yield* storeTestCloud({ env: { PLOYZ_HOSTED_DNS_URL: hostedDns.url } });
    const seeded = yield* seed.pipe(Effect.provideContext(cloud));
    expect(seeded).toMatchObject({ organizationSlug: "ada", bob: null });
    expect([seeded.cookie, seeded.graceCookie, seeded.linusCookie].every((cookie) => cookie.length > 0)).toBe(true);
  }).pipe(Effect.scoped), 120_000);
