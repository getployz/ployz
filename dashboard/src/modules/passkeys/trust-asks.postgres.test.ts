import { it } from "@effect/vitest";
import { Effect } from "effect";
import { expect } from "vitest";
import { user } from "#/modules/identity/tables";
import { member } from "#/modules/organization/tables";
import { askTrust, listPasskeys, PasskeyTrust, trustAsks, trustMemberPasskey } from "#/modules/passkeys/passkeys.server";
import { passkeyTrustAsk } from "#/modules/passkeys/tables";
import { Database } from "#/server/database.server";
import { passkeyOf, trusting } from "#/test/passkey-approval";
import { seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000c202";
const SOLO = "00000000-0000-4000-8000-00000000c203";

const stepNaming = (key: string) => ({
  body: JSON.stringify({ change: { kind: "trust", key: { kind: "passkey", passkey: { public_key: { algorithm: "es256", key } } } } }),
  signatures: [],
});

it.live("only an owner or admin trusts a member's passkey, and only the one that member asked for", () =>
  Effect.gen(function* () {
    const services = yield* storeTestCloud();
    const ownerId = yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
    const { drizzle } = yield* Database.pipe(Effect.provide(services));
    const memberOf = (email: string, name: string, role: "admin" | "member" = "member") => Effect.gen(function* () {
      const [person] = yield* drizzle.insert(user).values({ email, name }).returning();
      const id = person?.id ?? expect.fail("no person");
      yield* drizzle.insert(member).values({ userId: id, organizationId: ORGANIZATION, role });
      return id;
    });
    const ownerKey = yield* passkeyOf(ownerId).pipe(Effect.provide(services));
    const linus = yield* memberOf("linus@example.test", "Linus");
    const mo = yield* memberOf("mo@example.test", "Mo");
    const grace = yield* memberOf("grace@example.test", "Grace", "admin");
    const linusKey = yield* passkeyOf(linus).pipe(Effect.provide(services));
    const moKey = yield* passkeyOf(mo).pipe(Effect.provide(services));
    const graceKey = yield* passkeyOf(grace).pipe(Effect.provide(services));
    const run = <A, E>(effect: Effect.Effect<A, E, never>) => Effect.flip(effect);
    const providedWith = (key: { readonly code: string }) => <A, E, R>(effect: Effect.Effect<A, E, R>) =>
      effect.pipe(Effect.provideService(PasskeyTrust, trusting(key)), Effect.provide(services)) as Effect.Effect<A, E, never>;
    const provided = providedWith(ownerKey);

    expect(yield* providedWith(moKey)(listPasskeys({ userId: linus }, "shop"))).toMatchObject({ canAsk: false });
    expect(yield* run(providedWith(moKey)(askTrust({ userId: linus }, "shop", linusKey.code)))).toMatchObject({ _tag: "PasskeyRefused" });
    expect(yield* provided(listPasskeys({ userId: linus }, "shop"))).toMatchObject({ canAsk: true });

    expect(yield* run(provided(askTrust({ userId: mo }, "shop", linusKey.code)))).toMatchObject({ message: "That passkey isn't yours." });
    yield* provided(askTrust({ userId: linus }, "shop", linusKey.code));
    yield* provided(askTrust({ userId: linus }, "shop", linusKey.code));
    expect(yield* drizzle.select().from(passkeyTrustAsk)).toHaveLength(1);

    const step = stepNaming(linusKey.key);
    const trust = (userId: string, input: { readonly userId: string; readonly code: string; readonly step: typeof step }) =>
      provided(trustMemberPasskey({ userId }, { organizationSlug: "shop", ...input }));
    expect(yield* run(provided(trustAsks({ userId: mo }, "shop")))).toMatchObject({ _tag: "Forbidden" });
    expect(yield* run(trust(mo, { userId: linus, code: linusKey.code, step }))).toMatchObject({ _tag: "Forbidden" });
    expect(yield* run(trust(ownerId, { userId: linus, code: linusKey.code, step: stepNaming(moKey.key) })))
      .toMatchObject({ message: "That approval names another passkey. Try again." });
    expect(yield* run(trust(ownerId, { userId: mo, code: moKey.code, step: stepNaming(moKey.key) })))
      .toMatchObject({ message: "Nobody is waiting for that passkey to be trusted." });
    expect(yield* provided(trustAsks({ userId: ownerId }, "shop"))).toMatchObject({
      asks: [{ userId: linus, code: linusKey.code, name: "Linus" }],
      approvers: [{ credentialId: ownerKey.credentialId, code: ownerKey.code }],
    });

    yield* provided(askTrust({ userId: grace }, "shop", graceKey.code));
    expect(yield* provided(trustAsks({ userId: grace }, "shop"))).toMatchObject({
      asks: [{ userId: linus, code: linusKey.code, name: "Linus" }],
      approvers: [],
    });
    expect(yield* provided(trustAsks({ userId: ownerId }, "shop"))).toMatchObject({
      asks: [
        { userId: linus, code: linusKey.code, name: "Linus" },
        { userId: grace, code: graceKey.code, name: "Grace" },
      ],
      approvers: [{ credentialId: ownerKey.credentialId, code: ownerKey.code }],
    });
  }));

it.live("a solo owner whose passkey no Server trusts can't ask themselves to trust it", () =>
  Effect.gen(function* () {
    const services = yield* storeTestCloud();
    const ownerId = yield* seedStoreOrganization(SOLO).pipe(Effect.provide(services));
    const { drizzle } = yield* Database.pipe(Effect.provide(services));
    const ownKey = yield* passkeyOf(ownerId).pipe(Effect.provide(services));

    expect(yield* listPasskeys({ userId: ownerId }, "shop").pipe(Effect.provide(services))).toMatchObject({ canAsk: false });
    expect(yield* Effect.flip(askTrust({ userId: ownerId }, "shop", ownKey.code).pipe(Effect.provide(services))))
      .toMatchObject({ _tag: "PasskeyRefused" });
    expect(yield* drizzle.select().from(passkeyTrustAsk)).toHaveLength(0);

    yield* drizzle.insert(passkeyTrustAsk).values({ organizationId: SOLO, userId: ownerId, passkeyCode: ownKey.code });
    expect(yield* trustAsks({ userId: ownerId }, "shop").pipe(Effect.provide(services))).toMatchObject({ asks: [], approvers: [] });
  }));
