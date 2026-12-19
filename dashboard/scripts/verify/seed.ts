// Seeds a verification database: people, their sessions and Organizations, and a fake Server. up.sh runs it with
// runner.mjs, so `#/` imports resolve against this checkout. Typechecked with the app: a refactor that breaks it fails
// `pnpm typecheck`. Prints one line, `VERIFY_SEED <json>`: the organization slug and a session cookie per person (Ada's
// `cookie`, `graceCookie` and `linusCookie`). cli-as.sh signs a CLI in with a cookie.
//
// Ada Lovelace owns organization `ada`; Grace Hopper is an admin and Linus Torvalds a member there. A fake Server is
// paired there, with a throwaway Sealing Key no Server holds; nothing answers it, and shop--production's inbox holds a
// staged image change and an agent's proposal. VERIFY_REAL_SERVERS=1 leaves pairing to the real Servers that enroll next.
import { createHash, createHmac, generateKeyPairSync } from "node:crypto";
import { readFileSync } from "node:fs";
import { eq } from "drizzle-orm";
import { hashPassword } from "better-auth/crypto";
import { Effect } from "effect";
import { linkGithubInstallation, upsertCachedGithubRepositories, upsertGithubInstallation } from "#/modules/github/github.repository";
import { stagePatch } from "@ployz/sdk/config";
import { propose, saveStaging } from "#/modules/drafts/drafts.server";
import { InngestClient, type PloyzInngest } from "#/modules/inngest/client";
import { account, session, user } from "#/modules/identity/tables";
import { clusterSealingKey, organizationMachine } from "#/modules/machines/tables";
import { syncServerOfflineNotifications } from "#/modules/machines/server-offline-notifications.server";
import { verifyRuntimeMachineRows } from "#/modules/runtime/runtime-rows.verify-fixture";
import { ensurePersonalOrganizationForUser } from "#/modules/organization/organization-state.server";
import { member, organization } from "#/modules/organization/tables";
import { organizationSetup } from "#/modules/organization-setup/tables";
import { passkey } from "#/modules/passkeys/tables";
import { organizationPairing } from "#/modules/runtime/tables";
import { Database } from "#/server/database.server";
import { testPasskey } from "#/test/passkey-approval";
import { AppRuntime } from "#/server/runtime.server";
import { SecretEncryption } from "#/utils/encrypted-secret.server";

const BOB_PASSWORD = "verify-bob-password";
const ADA_GITHUB_ID = 9001;
const MACHINE_ID = "0123456789abcdef0123456789abcdef";
const env = (name: string) => {
  const value = process.env[name];
  if (!value) throw new Error(`seed.ts needs ${name}`);
  return value;
};

type FakeGithub = {
  users: Array<{ id: number; login: string; email: string }>;
  installations: Array<{
    id: number; account: { login: string; type: string }; users: string[];
    repositories: Array<{ id: number; name: string; private: boolean; default_branch: string; awaitsGrant?: boolean }>;
  }>;
};

const linkFakeGithub = (signedIn: { id: string; email: string }, organizationId: string) => Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const fixture = JSON.parse(readFileSync(".verify/github.json", "utf8")) as FakeGithub;
  const github = fixture.users.find((u) => u.email === signedIn.email);
  if (!github) return;
  yield* drizzle.insert(account).values({ userId: signedIn.id, providerId: "github", accountId: String(github.id) });
  const origin = env("PLOYZ_VERIFY_GITHUB_ORIGIN");
  const syncedAt = new Date();
  for (const installation of fixture.installations.filter((i) => i.users.includes(github.login))) {
    const owner = installation.account.login;
    yield* upsertGithubInstallation({
      installationId: installation.id, accountLogin: owner, accountType: installation.account.type, accountAvatarUrl: `${origin}/${owner}.png`,
    });
    yield* linkGithubInstallation({ organizationId, installationId: installation.id, connectedByUserId: signedIn.id, connectedGithubLogin: github.login });
    yield* upsertCachedGithubRepositories({
      installationId: installation.id, syncedAt,
      repositories: installation.repositories.filter((r) => !r.awaitsGrant).map((r) => ({
        id: r.id, name: r.name, full_name: `${owner}/${r.name}`, private: r.private, default_branch: r.default_branch,
        html_url: `${origin}/${owner}/${r.name}`, repo_updated_at: syncedAt.toISOString(),
      })),
    });
  }
});

const seedBob = Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const [bob] = yield* drizzle.insert(user).values({ email: "bob@example.com", emailVerified: true, name: "Bob Bobson" }).returning();
  if (!bob) return yield* Effect.die("No user.");
  const organizationId = yield* ensurePersonalOrganizationForUser(bob);
  const password = yield* Effect.promise(() => hashPassword(BOB_PASSWORD));
  yield* drizzle.insert(account).values({ userId: bob.id, providerId: "credential", accountId: bob.id, password });
  yield* linkFakeGithub(bob, organizationId);
  return { email: bob.email, password: BOB_PASSWORD };
});

export const seed = Effect.gen(function* () {
  const { drizzle } = yield* Database;

  // Ada signs in: the user row better-auth would write, then its create hook's personal organization.
  const [ada] = yield* drizzle.insert(user).values({ email: "ada@example.com", emailVerified: true, name: "Ada Lovelace" }).returning();
  if (!ada) return yield* Effect.die("No user.");
  const organizationId = yield* ensurePersonalOrganizationForUser(ada);
  const [org] = yield* drizzle.select({ slug: organization.slug }).from(organization).where(eq(organization.id, organizationId));
  const organizationSlug = org?.slug ?? "";
  const bob = process.env["PLOYZ_VERIFY_GITHUB_ORIGIN"] ? yield* linkFakeGithub(ada, organizationId).pipe(Effect.andThen(seedBob)) : null;
  // Ada signed in with GitHub.
  if (!process.env["PLOYZ_VERIFY_GITHUB_ORIGIN"]) {
    yield* drizzle.insert(account).values({ userId: ada.id, providerId: "github", accountId: String(ADA_GITHUB_ID) });
  }

  // A session better-auth accepts in Ada's organization: its row plus the HMAC-signed `better-auth.session_token` cookie.
  const signIn = (userId: string, token: string) => Effect.gen(function* () {
    const [signedIn] = yield* drizzle.insert(session).values({
      userId, token, expiresAt: new Date(Date.now() + 30 * 24 * 3600_000),
      activeOrganizationId: organizationId, activeOrganizationSlug: organizationSlug,
    }).returning({ id: session.id });
    if (!signedIn) return yield* Effect.die("No session.");
    return encodeURIComponent(`${token}.${createHmac("sha256", env("BETTER_AUTH_SECRET")).update(token).digest("base64")}`);
  });
  const token = env("VERIFY_SESSION_TOKEN");
  const cookie = yield* signIn(ada.id, token);
  // Colleagues sign up with their own personal organization, then join Ada's. Their session tokens derive from Ada's, so
  // their cookies also keep their values across a reseed.
  const colleague = (name: string, email: string, role: "admin" | "member") => Effect.gen(function* () {
    const [person] = yield* drizzle.insert(user).values({ email, emailVerified: true, name }).returning();
    if (!person) return yield* Effect.die("No user.");
    yield* ensurePersonalOrganizationForUser(person);
    yield* drizzle.insert(member).values({ userId: person.id, organizationId, role });
    return yield* signIn(person.id, createHash("sha256").update(`${token}:${email}`).digest("hex"));
  });
  const grace = yield* colleague("Grace Hopper", "grace@example.com", "admin");
  const linus = yield* colleague("Linus Torvalds", "linus@example.com", "member");

  if (process.env["VERIFY_REAL_SERVERS"] !== "1") {
    // The fake Server: a pairing, one Machine row and its Cluster's Sealing Key.
    const encryption = yield* SecretEncryption;
    const pairingSecret = "ppair_verify";
    const clusterKey = createHash("sha256").update(pairingSecret).digest("hex");
    yield* drizzle.insert(organizationPairing).values({
      organizationId, encryptedPairingSecret: encryption.encrypt(pairingSecret),
      founderClaimMachineId: MACHINE_ID as never, founderMachineId: MACHINE_ID as never,
    });
    yield* drizzle.insert(organizationMachine).values({
      organizationId, machineId: MACHINE_ID as never, clusterKey, encryptedCapability: encryption.encrypt("cap"),
    });
    const publicKey = Buffer.from(generateKeyPairSync("x25519").publicKey.export({ format: "jwk" }).x ?? "", "base64url").toString("base64");
    yield* drizzle.insert(clusterSealingKey).values({ organizationId, clusterKey, publicKey });
    if (process.env["PLOYZ_VERIFY_RUNTIME"] === "1") {
      yield* syncServerOfflineNotifications(organizationId, { machines: verifyRuntimeMachineRows(), incomplete: [] });
    }
    // The inbox the CLI and the dashboard share: a change staged on shop's web, and an agent's proposal beside it. No
    // Server answers the fake one, so the canvas can't land them on anything.
    const web = "0123456789abcdef0123456789abcdef";
    yield* saveStaging(organizationId, "shop--production", stagePatch({ namespace: "shop--production" }, {
      stage: { service_id: web, name: "web", edit: { image: { from: "nginx:1.28-alpine", to: "nginx:1.29-alpine" } } },
    }), 0, { kind: "person", userId: ada.id });
    yield* propose(organizationId, {
      title: "Turn on debug logs",
      author: { kind: "agent", userId: ada.id, client: "claude" },
      patch: stagePatch({ namespace: "shop--production" }, {
        stage: { service_id: web, name: "web", edit: { var: { key: "LOG_LEVEL", from: "info", to: "debug" } } },
      }),
    });
  }

  // Everyone signed up past the passkey page and finished each Organization's Setup, so pages open as they would for them.
  const people = yield* drizzle.select({ id: user.id, email: user.email }).from(user);
  for (const person of people) {
    const { code, credentialId, key } = testPasskey();
    yield* drizzle.insert(passkey).values({ userId: person.id, code, credentialId, algorithm: "es256", publicKey: key, account: person.email });
  }
  const organizations = yield* drizzle.select({ organizationId: organization.id }).from(organization);
  yield* drizzle.insert(organizationSetup).values(organizations.map((o) => ({ ...o, completedAt: new Date() })));

  return { organizationSlug, cookie, graceCookie: grace, linusCookie: linus, bob };
});

// Without real Servers no Inngest answers, and the SDK retries each refused send for about 1.8 s. Refuse it at once.
const refuseSends = (inngest: PloyzInngest): PloyzInngest =>
  Object.assign(Object.create(inngest), { send: () => Promise.reject(new Error("no Inngest runs without real Servers")) });

export async function run() {
  const program = process.env["VERIFY_REAL_SERVERS"] === "1" ? seed : seed.pipe(Effect.updateService(InngestClient, refuseSends));
  console.log(`VERIFY_SEED ${JSON.stringify(await AppRuntime.runPromise(program))}`);
}
