import { eq } from "drizzle-orm";
import { Cause, Context, Effect, Exit, Latch, Layer, Schema, Scope } from "effect";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { OrganizationChanges, OrganizationChangesLive } from "#/collections/change-log/org-changes.server";
import { collectionsOf } from "#/collections/change-sources";
import { changeNameSchema, type ChangeName } from "#/collections/read.contract";
import { asTestDouble } from "#/lib/test-double";
import { Auth, type AuthService, type AuthSession } from "#/modules/identity/auth.server";
import { user } from "#/modules/identity/tables";
import { member, organization } from "#/modules/organization/tables";
import { SupportStaff, supportStaffOf } from "#/modules/organization/access.server";
import { handleOrgChangesRequest } from "#/routes/api/org/-changes.handler";
import { Database, DedicatedConnection, makeDedicatedConnection, type DatabaseService } from "#/server/database.server";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";

const ACME = "00000000-0000-4000-8000-0000000000a1";

let harness: PostgresTestHarness;
let ada: string;
let outsider: string;
let changes: Context.Context<OrganizationChanges>;
const scope = Scope.makeUnsafe();
/** Runs after each shared read of the change log has its answer, and before any stream sees it. */
let afterRead: () => Promise<void> = () => Promise.resolve();
/** The change poll's own Postgres connections. */
const polls = { opened: 0 };

beforeAll(async () => {
  // Its own server: another file's open transaction would hold back the horizon every stream waits for.
  harness = await startPostgresTestHarness({ ownServer: true });
  const open = makeDedicatedConnection(harness.databaseUrl).open.pipe(Effect.map((connection) => {
    polls.opened += 1;
    const execute = async (...query: Parameters<typeof connection.execute>) => {
      const answer = await connection.execute(...query);
      await afterRead();
      return answer;
    };
    const intercepted: typeof connection = Object.create(connection, { execute: { value: execute } });
    return intercepted;
  }));
  changes = await harness.runEffect(Layer.buildWithScope(OrganizationChangesLive, scope).pipe(
    Effect.provideService(DedicatedConnection, { open }),
  ));
  [ada, outsider] = (await harness.db.insert(user).values([
    { email: "ada@example.test", name: "Ada" },
    { email: "eve@example.test", name: "Eve" },
  ]).returning({ id: user.id })).map((row) => row.id) as [string, string];
  await harness.db.insert(organization).values({ id: ACME, name: "Acme", slug: "acme" });
  await harness.db.insert(member).values({ userId: ada, organizationId: ACME, role: "owner" });
}, 60_000);

afterAll(async () => {
  await Effect.runPromise(Scope.close(scope, Exit.void));
  await harness?.stop();
});

const requestFor = (slug: string) => new Request(`http://localhost/api/org/changes?organizationSlug=${slug}`);

function signedInAs(userId: string | null) {
  const session = userId === null ? null : asTestDouble<AuthSession>()({ user: { id: userId } });
  return Effect.provideService(Auth, asTestDouble<AuthService>()({ getSession: () => Effect.succeed(session) }));
}

const openStream = (userId: string | null, overrides: Partial<DatabaseService> = {}, slug = "acme") => harness.runEffect(
  handleOrgChangesRequest(requestFor(slug), slug).pipe(
    Effect.provide(changes),
    signedInAs(userId),
    Effect.provideService(SupportStaff, supportStaffOf([])),
    Effect.updateService(Database, (database) => ({ ...database, ...overrides })),
  ),
);

const rename = (organizationId: string) =>
  harness.db.update(organization).set({ name: `Renamed ${crypto.randomUUID()}` }).where(eq(organization.id, organizationId));

async function createOrganization(slug: string) {
  const [row] = await harness.db.insert(organization).values({ name: slug, slug }).returning({ id: organization.id });
  const id = row?.id ?? "";
  await harness.db.insert(member).values({ userId: ada, organizationId: id, role: "owner" });
  return id;
}

const decodeChanges = Schema.decodeUnknownSync(Schema.fromJsonString(Schema.Struct({ collections: Schema.Array(changeNameSchema) })));

/** Opens `slug`'s stream as Ada. `next` is the collections its next change names, or null once it ended. */
async function follow(slug: string) {
  const response = await openStream(ada, {}, slug);
  const reader = response.body?.pipeThrough(new TextDecoderStream()).getReader();
  if (reader === undefined) throw new Error("The change stream has no body.");
  return {
    async next(): Promise<readonly ChangeName[] | null> {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) return null;
        const data = /^event: changes\ndata: (.*)\n\n$/.exec(value)?.[1];
        if (data !== undefined) return decodeChanges(data).collections;
      }
    },
    close: () => reader.cancel(),
  };
}

/** Holds the next shared read between its answer and the streams: `answered` opens once it has one, and opening `released` delivers it. */
function holdNextRead() {
  const answered = Latch.makeUnsafe();
  const released = Latch.makeUnsafe();
  afterRead = () => {
    afterRead = () => Promise.resolve();
    answered.openUnsafe();
    return Effect.runPromise(released.await);
  };
  return { answered, released };
}

const renamed = collectionsOf(["organization"]);
const joined = collectionsOf(["member"]);

describe("the Organization change stream", () => {
  it.each([
    ["anonymous", null, "Unauthorized"],
    ["non-member", "outsider", "The organization was not found."],
  ])("refuses %s requests", async (_name, who, message) => {
    const exit = await Effect.runPromise(Effect.exit(Effect.promise(() => openStream(who === "outsider" ? outsider : null))));
    expect(Exit.isFailure(exit) && Cause.pretty(exit.cause)).toContain(message);
  });

  it("ends the stream when the change log can't be read, so EventSource reconnects", async () => {
    const real = await harness.runEffect(Database);
    const failing: DatabaseService["drizzle"] = Object.create(real.drizzle, { execute: { value: () => Effect.fail(new Error("database down")) } });
    const response = await openStream(ada, { drizzle: failing });
    // It still opens the stream with `retry:` and ends at once.
    expect(response.status).toBe(200);
    expect(await response.text()).toBe("retry: 1000\n\n");
  });

  it("tells each Organization's streams its own changes, and ends only a removed one's", async () => {
    const beta = await createOrganization("beta");
    const [acmeTab, otherAcmeTab, betaTab] = await Promise.all([follow("acme"), follow("acme"), follow("beta")]);
    const betaHears = betaTab.next();

    await rename(ACME);
    expect(await acmeTab.next()).toEqual(renamed);
    expect(await otherAcmeTab.next()).toEqual(renamed);
    // Beta's first news is its own change, not Acme's earlier one.
    await harness.db.insert(member).values({ userId: outsider, organizationId: beta, role: "member" });
    expect(await betaHears).toEqual(joined);

    await harness.db.delete(organization).where(eq(organization.id, beta));
    // The deletion's own changes may come first.
    while (await betaTab.next() !== null);
    await rename(ACME);
    expect(await acmeTab.next()).toEqual(renamed);
    await Promise.all([acmeTab.close(), otherAcmeTab.close()]);
  });

  it("keeps a stream that joins during a read of an Organization the read has not seen", async () => {
    const acmeTab = await follow("acme");
    const acmeHears = acmeTab.next();
    const read = holdNextRead();
    await Effect.runPromise(read.answered.await);
    const gamma = await createOrganization("gamma");
    const gammaTab = await follow("gamma");
    const gammaHears = gammaTab.next();
    await rename(gamma);
    await rename(ACME);
    read.released.openUnsafe();

    expect(await gammaHears).toEqual(renamed);
    expect(await acmeHears).toEqual(renamed);
    await Promise.all([acmeTab.close(), gammaTab.close()]);
  });

  it("tells a stream every change since it opened, though the shared read is already past it", async () => {
    const early = await follow("acme");
    // Opened, so its client counts on hearing the rename, but not pulled until the other stream has heard it.
    const late = await follow("acme");
    await rename(ACME);
    expect(await early.next()).toEqual(renamed);

    expect(await late.next()).toEqual(renamed);
    await Promise.all([early.close(), late.close()]);
  });

  it("keeps streams open when a read fails, and tells them what changed meanwhile from a new connection", async () => {
    const tab = await follow("acme");
    const hears = tab.next();
    const read = holdNextRead();
    await Effect.runPromise(read.answered.await);
    const { opened } = polls;
    await rename(ACME);
    afterRead = () => {
      afterRead = () => Promise.resolve();
      return Promise.reject(new Error("connection lost"));
    };
    read.released.openUnsafe();

    expect(await hears).toEqual(renamed);
    expect(polls.opened).toBe(opened + 1);
    await tab.close();
  });
});
