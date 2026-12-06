import { and, eq, sql } from "drizzle-orm";
import { ConfigProvider, Effect, Layer } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import type { JsonValue } from "@ployz/sdk";
import { asRecord } from "#/lib/json";
import { asTestDouble } from "#/lib/test-double";
import { type Caller, FULL_GRANT } from "#/modules/identity/actor";
import { user } from "#/modules/identity/tables";
import { invitation, member, organization } from "#/modules/organization/tables";
import { operationProposals } from "#/modules/proposals/tables";
import { InngestClient } from "#/modules/inngest/client";
import { acceptInvite, readInvite, revokeInvite } from "#/modules/organization/invitation.server";
import { orgInviteLs, orgLeave, orgMemberInvite, orgMemberRemove, orgMemberRole, orgMembers } from "#/modules/organization/members.commands.server";
import { getOrganizationState } from "#/modules/organization/organization-state.server";
import { Auth, type AuthService } from "#/modules/identity/auth.server";
import { AppConfig } from "#/server/config.server";
import type { Database } from "#/server/database.server";
import { testConfigEnvironment } from "#/test/config-environment";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import { PERSON_ONLY_REFUSAL } from "#/modules/policy/decide";

const ACME = "00000000-0000-4000-8000-00000000c001";

const inngest = new Inngest({ id: "invitation-test" });
vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
const noSession = asTestDouble<AuthService>()({ getSession: () => Effect.succeed(null) });
const config = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({ env: { ...testConfigEnvironment(), NODE_ENV: "test", DATABASE_URL: "postgres://unused@localhost/unused" } }))));

let harness: PostgresTestHarness;
const ids = { ada: "", bob: "", carol: "", dan: "", eve: "" };

const run = <A, E>(effect: Effect.Effect<A, E, Database | InngestClient | Auth | AppConfig>) =>
  harness.runEffect(effect.pipe(Effect.provideService(InngestClient, inngest), Effect.provideService(Auth, noSession), Effect.provide(config)));

const roleOf = async (userId: string) => (await harness.db.select({ role: member.role }).from(member)
  .where(and(eq(member.organizationId, ACME), eq(member.userId, userId))))[0]?.role ?? null;

const COMMANDS = {
  org_member_invite: orgMemberInvite,
  org_member_role: orgMemberRole,
  org_members: orgMembers,
  org_invite_ls: orgInviteLs,
  org_member_remove: orgMemberRemove,
  org_leave: orgLeave,
};

/** Runs a member command as `who`, holding whatever role they have in Acme now. */
const as = async (who: keyof typeof ids, name: keyof typeof COMMANDS, input: JsonValue, via: Caller["via"] = "dashboard", approved: string | null = null) => {
  const caller: Caller = {
    userId: ids[who],
    organization: { id: ACME, slug: "acme" },
    credential: { kind: "session", id: `${who}-session` },
    role: await roleOf(ids[who]),
    support: null,
    via,
  };
  const command: { invoke: (caller: Caller, raw: JsonValue, call: { approved: string | null; key: null }) => Effect.Effect<
    { ok: true; output: unknown } | { ok: false; refusal: { code: string; message: string; details?: unknown } },
    unknown,
    Database | InngestClient | Auth | AppConfig
  > } = COMMANDS[name];
  return run(command.invoke(caller, input, { approved, key: null }));
};

const outcome = (effect: Effect.Effect<unknown, { readonly _tag: string }, Database | InngestClient | Auth | AppConfig>) =>
  run(effect.pipe(Effect.as("ok"), Effect.catch((error) => Effect.succeed(error._tag))));

const lockWaiter = () => vi.waitFor(async () => {
  expect((await harness.pool.query("select 1 from pg_stat_activity where datname = current_database() and wait_event_type = 'Lock'")).rowCount)
    .toBeGreaterThan(0);
});
const tokenOf = (link: string) => new URL(link).pathname.split("/").at(-1) ?? "";

const invite = async (who: keyof typeof ids, input: JsonValue) => {
  const result = await as(who, "org_member_invite", input);
  if (!result.ok) throw new Error(result.refusal.message);
  return result.output as { id: string; link: string };
};

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  const users = await harness.db.insert(user).values([
    { email: "ada@example.test", name: "Ada" },
    { email: "bob@example.test", name: "Bob" },
    { email: "carol@example.test", name: "Carol" },
    { email: "dan@example.test", name: "Dan" },
    { email: "eve@example.test", name: "Eve" },
  ]).returning({ id: user.id });
  [ids.ada, ids.bob, ids.carol, ids.dan, ids.eve] = users.map((row) => row.id) as [string, string, string, string, string];
  await harness.db.insert(organization).values({ id: ACME, name: "Acme", slug: "acme" });
  await harness.db.insert(member).values([
    { userId: ids.ada, organizationId: ACME, role: "owner" },
    { userId: ids.carol, organizationId: ACME, role: "admin" },
  ]);
}, 60_000);

afterAll(async () => {
  await harness?.stop();
});

describe("invite links", () => {
  it("lets whoever opens the link join once with the role it names, and no one after", async () => {
    const { link } = await invite("ada", { role: "admin" });
    expect(link.startsWith("http://localhost:3000/invite/")).toBe(true);
    const token = tokenOf(link);
    expect(await run(readInvite(token, null))).toMatchObject({ organization: "Acme", slug: "acme", invitedBy: "Ada", role: "admin", state: "pending" });

    expect(await run(acceptInvite(token, ids.bob))).toEqual({ slug: "acme" });
    expect(await roleOf(ids.bob)).toBe("admin");
    expect((await run(readInvite(token, null)))?.state).toBe("accepted");
    expect(await outcome(acceptInvite(token, ids.dan))).toBe("Conflict");
    expect(await roleOf(ids.dan)).toBeNull();
  });

  it("tells whoever opens the link whether they are in the Organization already", async () => {
    const token = tokenOf((await invite("ada", { role: "member" })).link);
    expect((await run(readInvite(token, null)))?.member).toBe(false);
    expect((await run(readInvite(token, ids.eve)))?.member).toBe(false);
    expect((await run(readInvite(token, ids.ada)))).toMatchObject({ state: "pending", member: true });

    await run(acceptInvite(token, ids.eve));
    expect((await run(readInvite(token, ids.eve)))).toMatchObject({ state: "accepted", member: true, membershipEnded: false });
    await harness.db.delete(member).where(and(eq(member.organizationId, ACME), eq(member.userId, ids.eve)));
    // Removed, Eve's own spent invite says her membership ended; to anyone else it was just used.
    expect((await run(readInvite(token, ids.eve)))).toMatchObject({ state: "accepted", member: false, membershipEnded: true });
    expect((await run(readInvite(token, ids.dan)))).toMatchObject({ state: "accepted", member: false, membershipEnded: false });
    expect((await run(readInvite(token, null)))?.membershipEnded).toBe(false);
  });

  it("keeps only a hash of the token, so the stored row cannot be replayed as a link", async () => {
    const { id, link } = await invite("ada", {});
    const [row] = await harness.db.select({ tokenHash: invitation.tokenHash }).from(invitation).where(eq(invitation.id, id));
    expect(row?.tokenHash).not.toContain(tokenOf(link));
    expect(await run(readInvite(row?.tokenHash ?? "", null))).toBeNull();
  });

  it("refuses an expired link and a revoked one", async () => {
    const expired = await invite("ada", { email: "dan@example.test" });
    await harness.db.update(invitation).set({ expiresAt: new Date(Date.now() - 1000) }).where(eq(invitation.id, expired.id));
    expect((await run(readInvite(tokenOf(expired.link), null)))?.state).toBe("expired");
    expect(await outcome(acceptInvite(tokenOf(expired.link), ids.dan))).toBe("Conflict");

    const revoked = await invite("carol", { email: "dan@example.test" });
    const pendingIds = async () => {
      const listed = await as("carol", "org_invite_ls", {});
      return listed.ok ? (listed.output as Array<{ id: string }>).map((row) => row.id) : [];
    };
    expect(await as("carol", "org_invite_ls", {})).toMatchObject({
      ok: true,
      output: expect.arrayContaining([expect.objectContaining({ id: revoked.id, email: "dan@example.test", invited_by: "Carol" })]),
    });
    expect(await pendingIds()).not.toContain(expired.id);
    expect(await as("carol", "org_member_remove", { invite: "dan@example.test" })).toMatchObject({ ok: true });
    expect((await run(readInvite(tokenOf(revoked.link), null)))?.state).toBe("revoked");
    expect(await outcome(acceptInvite(tokenOf(revoked.link), ids.dan))).toBe("Conflict");
    expect(await roleOf(ids.dan)).toBeNull();
    expect(await pendingIds()).not.toContain(revoked.id);
  });

  // Catches a person asked to approve revoking an invite named only by an id they can't place, or an agent revoking one alone.
  it("holds an agent's revoke of a link invite for a person, and asks a person's ployz naming it by its role, not its id", async () => {
    const { id } = await invite("ada", { role: "admin" });
    expect(await as("carol", "org_member_remove", { invite: id }, "agent")).toMatchObject({ ok: false, refusal: { code: "conflict", details: { status: "presented" } } });
    expect(await harness.db.select({ status: operationProposals.status, steps: operationProposals.steps }).from(operationProposals).where(eq(operationProposals.organizationId, ACME)))
      .toMatchObject([{ status: "presented", steps: [{ verb: "call", title: expect.stringContaining("admin link"), call: { command: "org_member_remove", input: { invite: id } } }] }]);
    expect(await as("carol", "org_member_invite", { role: "member" }, "agent")).toMatchObject({ ok: false, refusal: { code: "forbidden", message: PERSON_ONLY_REFUSAL } });
    expect((await harness.db.select({ status: invitation.status }).from(invitation).where(eq(invitation.id, id)))[0]?.status).toBe("pending");
    const asked = await as("carol", "org_member_remove", { invite: id }, "cli");
    expect(asked).toMatchObject({ ok: false, refusal: { code: "approval_required", details: { who: "you", effects: [{ kind: "revokes_invite", name: "admin link" }] } } });
    const approval = asked.ok ? expect.fail("revoked without a yes") : asRecord(asked.refusal.details)?.["approval"];
    expect(await as("carol", "org_member_remove", { invite: id }, "cli", String(approval))).toMatchObject({ ok: true });
    expect((await harness.db.select({ status: invitation.status }).from(invitation).where(eq(invitation.id, id)))[0]?.status).toBe("revoked");
  });

  it("refuses to revoke a link someone joins through while the revoke runs", async () => {
    const { id, link } = await invite("ada", {});
    const { revoke } = await harness.db.transaction(async (tx) => {
      await tx.select({ id: invitation.id }).from(invitation).where(eq(invitation.id, id)).for("update");
      const revoke = outcome(revokeInvite(ACME, id));
      await lockWaiter();
      await tx.update(invitation).set({ status: "accepted", acceptedByUserId: ids.bob }).where(eq(invitation.id, id));
      return { revoke };
    });
    expect(await revoke).toBe("Conflict");
    expect((await run(readInvite(tokenOf(link), null)))?.state).toBe("accepted");
  });

  it("refuses a link whose sender stops being an admin while someone joins through it", async () => {
    const { link } = await invite("carol", {});
    const { joined } = await harness.db.transaction(async (tx) => {
      await tx.update(member).set({ role: "member" }).where(and(eq(member.organizationId, ACME), eq(member.userId, ids.carol)));
      const joined = outcome(acceptInvite(tokenOf(link), ids.dan));
      await lockWaiter();
      return { joined };
    });
    expect(await joined).toBe("Conflict");
    expect(await roleOf(ids.dan)).toBeNull();
    await harness.db.update(member).set({ role: "admin" }).where(and(eq(member.organizationId, ACME), eq(member.userId, ids.carol)));
  });

  it("refuses a link whose deadline passes while its accept waits on the invite's lock", async () => {
    const { id, link } = await invite("ada", {});
    const { joined } = await harness.db.transaction(async (tx) => {
      await tx.select({ id: invitation.id }).from(invitation).where(eq(invitation.id, id)).for("update");
      const joined = outcome(acceptInvite(tokenOf(link), ids.dan));
      await lockWaiter();
      // The deadline lands inside the wait: after the accept's transaction began, before it holds the row.
      await tx.update(invitation).set({ expiresAt: sql`clock_timestamp()` }).where(eq(invitation.id, id));
      return { joined };
    });
    expect(await joined).toBe("Conflict");
    expect(await roleOf(ids.dan)).toBeNull();
  });

  it("shows a link from a sender who is no longer an admin as revoked, and lets someone else invite that email again", async () => {
    const sent = await invite("carol", { email: "dan@example.test" });
    await harness.db.update(member).set({ role: "member" }).where(and(eq(member.organizationId, ACME), eq(member.userId, ids.carol)));
    expect((await run(readInvite(tokenOf(sent.link), null)))?.state).toBe("revoked");
    const listed = await as("ada", "org_invite_ls", {});
    expect(listed.ok ? (listed.output as Array<{ id: string }>).map((row) => row.id) : null).not.toContain(sent.id);
    const again = await invite("ada", { email: "dan@example.test" });
    expect(await as("ada", "org_member_remove", { invite: "dan@example.test" })).toMatchObject({ ok: true, output: { id: again.id } });
    await harness.db.update(member).set({ role: "admin" }).where(and(eq(member.organizationId, ACME), eq(member.userId, ids.carol)));
  });
});

describe("member commands", () => {
  it("refuses a member who invites, changes a role, or removes someone, and lists no pending invites to them", async () => {
    const { link } = await invite("ada", {});
    await run(acceptInvite(tokenOf(link), ids.eve));
    expect(await roleOf(ids.eve)).toBe("member");
    await invite("ada", { email: "frank@example.test" });
    expect(await as("eve", "org_invite_ls", {})).toEqual({ ok: false, refusal: expect.objectContaining({ code: "forbidden" }) });
    expect(await as("eve", "org_member_invite", {})).toMatchObject({ ok: false, refusal: { code: "forbidden" } });
    expect(await as("eve", "org_member_role", { member: "carol@example.test", role: "member" })).toMatchObject({ ok: false, refusal: { code: "forbidden" } });
    expect(await as("eve", "org_member_remove", { member: "Carol" })).toMatchObject({ ok: false, refusal: { code: "forbidden" } });
    expect(await roleOf(ids.carol)).toBe("admin");
  });

  it("refuses an admin who makes an owner or touches one, and lets an owner do it", async () => {
    expect(await as("carol", "org_member_role", { member: "eve@example.test", role: "owner" })).toMatchObject({ ok: false, refusal: { code: "forbidden" } });
    expect(await as("carol", "org_member_remove", { member: "ada@example.test" })).toMatchObject({ ok: false, refusal: { code: "forbidden" } });
    expect(await roleOf(ids.eve)).toBe("member");
    expect(await as("carol", "org_member_role", { member: "Eve", role: "admin" })).toMatchObject({ ok: true, output: { email: "eve@example.test", role: "admin" } });
    expect(await as("ada", "org_member_role", { member: "Eve", role: "owner" })).toMatchObject({ ok: true });
    expect(await roleOf(ids.eve)).toBe("owner");
  });

  it("never lets an agent driving a person's ployz leave for them", async () => {
    expect(await as("ada", "org_leave", { organization: ACME }, "agent")).toMatchObject({ ok: false, refusal: { code: "forbidden" } });
    expect(await roleOf(ids.ada)).toBe("owner");
  });

  it("refuses the last owner who leaves or steps down, and lets them once another owner exists", async () => {
    expect(await as("ada", "org_member_remove", { member: "eve@example.test" })).toMatchObject({ ok: true });
    expect(await as("ada", "org_leave", { organization: ACME })).toMatchObject({ ok: false, refusal: { code: "conflict" } });
    expect(await as("ada", "org_member_role", { member: "ada@example.test", role: "admin" })).toMatchObject({ ok: false, refusal: { code: "conflict" } });
    expect(await as("ada", "org_member_remove", { member: "ada@example.test" }, "cli")).toMatchObject({
      ok: false,
      refusal: { code: "conflict", message: "An Organization needs an owner. Make someone else an owner first.", writes: "none" },
    });
    expect(await as("ada", "org_member_role", { member: "ada@example.test", role: "member" }, "cli")).toMatchObject({
      ok: false,
      refusal: { code: "conflict", message: "An Organization needs an owner. Make someone else an owner first.", writes: "none" },
    });
    expect(await roleOf(ids.ada)).toBe("owner");

    expect(await as("ada", "org_member_role", { member: "Carol", role: "owner" })).toMatchObject({ ok: true });
    expect(await as("ada", "org_leave", { organization: ACME })).toMatchObject({ ok: true });
    expect(await roleOf(ids.ada)).toBeNull();
  });

  it("asks which one when two members share a name", async () => {
    await harness.db.update(user).set({ name: "Sam" }).where(eq(user.id, ids.bob));
    await harness.db.update(user).set({ name: "Sam" }).where(eq(user.id, ids.carol));
    expect(await as("carol", "org_member_remove", { member: "Sam" })).toMatchObject({
      ok: false,
      refusal: { code: "ambiguous" },
    });
    expect(await roleOf(ids.bob)).toBe("admin");
  });

  it("reads a selector with an @ as an email only, never as a name", async () => {
    await harness.db.update(user).set({ name: "dan@example.test" }).where(eq(user.id, ids.bob));
    expect(await as("carol", "org_member_remove", { member: "dan@example.test" })).toMatchObject({ ok: false, refusal: { code: "not_found" } });
    expect(await roleOf(ids.bob)).toBe("admin");
  });
});

describe("org leave", () => {
  const BRAVO = "00000000-0000-4000-8000-00000000c002";
  const CHARLIE = "00000000-0000-4000-8000-00000000c003";
  let fay = "";
  const leave = (credential: Caller["credential"], acting: { id: string; slug: string }, organization: string) =>
    run(orgLeave.invoke({ userId: fay, organization: acting, credential, role: "member", support: null, via: "cli" }, { organization }, { approved: null, key: null }));
  const membershipsOf = async (userId: string) => (await harness.db.select({ slug: organization.slug }).from(member)
    .innerJoin(organization, eq(organization.id, member.organizationId)).where(eq(member.userId, userId)))
    .map((row) => row.slug).sort();

  beforeAll(async () => {
    const [row] = await harness.db.insert(user).values({ email: "fay@example.test", name: "Fay" }).returning({ id: user.id });
    fay = row?.id ?? "";
    await harness.db.insert(organization).values([{ id: BRAVO, name: "Bravo", slug: "bravo" }, { id: CHARLIE, name: "Charlie", slug: "charlie" }]);
    await harness.db.insert(member).values([
      { userId: ids.ada, organizationId: BRAVO, role: "owner" },
      { userId: fay, organizationId: BRAVO, role: "member" },
      { userId: fay, organizationId: CHARLIE, role: "owner" },
      { userId: ids.ada, organizationId: CHARLIE, role: "owner" },
    ]);
  });

  it("leaves the Organization it names even when the session acts in another", async () => {
    const session = { kind: "session", id: "fay-session" } as const;
    expect(await leave(session, { id: CHARLIE, slug: "charlie" }, BRAVO)).toMatchObject({ ok: true, output: { organization: "bravo" } });
    expect(await membershipsOf(fay)).toEqual(["charlie"]);
  });

  it("refuses an Organization the caller may not act in and changes nothing", async () => {
    const session = { kind: "session", id: "fay-session" } as const;
    expect(await leave(session, { id: CHARLIE, slug: "charlie" }, ACME)).toMatchObject({ ok: false, refusal: { code: "not_found" } });
    // A slug no longer names the Organization to leave; only its ID does.
    expect(await leave(session, { id: CHARLIE, slug: "charlie" }, "charlie")).toMatchObject({ ok: false, refusal: { code: "not_found" } });
    expect(await membershipsOf(fay)).toEqual(["charlie"]);
  });

  it("refuses a token, even a full one leaving its own Organization, and changes nothing", async () => {
    const token = { kind: "token", id: "fay-token", grant: FULL_GRANT, made: "cli" } as const;
    await harness.db.insert(member).values({ userId: fay, organizationId: BRAVO, role: "member" });
    const refusal = { code: "forbidden", message: "A token can't leave for you. Run `ployz login`, then leave." };
    expect(await leave(token, { id: CHARLIE, slug: "charlie" }, BRAVO)).toMatchObject({ ok: false, refusal });
    expect(await leave(token, { id: BRAVO, slug: "bravo" }, BRAVO)).toMatchObject({ ok: false, refusal });
    expect(await membershipsOf(fay)).toEqual(["bravo", "charlie"]);
  });
});

describe("a former member", () => {
  const stateOf = (who: keyof typeof ids, slug: string) =>
    run(getOrganizationState({ userId: ids[who] }, slug));

  it("learns they are no longer a member of an Organization they joined, while anyone else learns nothing", async () => {
    expect(await roleOf(ids.dan)).toBeNull();
    expect(await stateOf("eve", "acme")).toMatchObject({ formerOrganization: "Acme" });
    expect(await stateOf("dan", "acme")).toMatchObject({ formerOrganization: null });
    expect(await stateOf("eve", "nowhere")).toMatchObject({ formerOrganization: null });
    expect(await stateOf("carol", "acme")).toMatchObject({ formerOrganization: null, activeOrganization: { slug: "acme" } });
  });
});
