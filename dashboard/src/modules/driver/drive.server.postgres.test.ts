import { randomUUID } from "node:crypto";
import type { Drive, JsonValue } from "@ployz/sdk";
import { Effect } from "effect";
import { expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { GithubAuthority } from "#/modules/github/github-authority.server";
import { GithubApi, GithubReadLimited } from "#/modules/github/github-observation.api";
import { linkGithubInstallation, upsertCachedGithubRepositories } from "#/modules/github/github.repository";
import { type ConnectedRuntimeClient, OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { fakeGithubApiBy, fakeGithubAuthority } from "#/test/fake-github";
import { startPostgresTestHarness } from "#/test/postgres";
import { runDrive } from "./drive.server";

const REPOSITORY = 42;
const HEAD = "b".repeat(40);
const head = { kind: "head", repositoryId: REPOSITORY, branch: "main" } as const;
const push = { kind: "push", installationId: 7, repositoryId: REPOSITORY, repository: "acme/web", branch: "main", commit: "a".repeat(40) } as const;

it("reads a pushed repository's code only for an Organization whose rule covers it and whose link can still read it, ships a branch's newest commit, and waits out a read limit", async () => {
  const harness = await startPostgresTestHarness();
  try {
    const [shop, lab, idle] = [randomUUID(), randomUUID(), randomUUID()];
    await harness.pool.query("insert into organization(id,name,slug) values($1,'Shop','shop'),($2,'Lab','lab'),($3,'Idle','idle')", [shop, lab, idle]);
    await harness.pool.query("insert into github_installation(installation_id,account_login,account_type) values(7,'acme','Organization')");
    // Lab was linked by mallory, who has since left acme on GitHub and reads nothing there.
    for (const [organizationId, login] of [[shop, "ada"], [lab, "mallory"], [idle, "ada"]] as const) {
      await harness.runEffect(linkGithubInstallation({ organizationId, installationId: 7, connectedByUserId: null, connectedGithubLogin: login }));
    }
    const github = fakeGithubApiBy((request): JsonValue | undefined => {
      if (request.path === `/repositories/${REPOSITORY}/collaborators/ada/permission`) return { permission: "admin" };
      return request.path.startsWith("/repos/acme/web/git/ref/") ? { ref: "refs/heads/main", object: { type: "commit", sha: HEAD } } : undefined;
    });
    let limited = false;
    const authority = fakeGithubAuthority({
      readToken: () => limited ? Effect.fail(new GithubReadLimited(1500)) : Effect.succeed("fake-read-token-7"),
    });
    const drives: Array<{ readonly organizationId: string; readonly drive: Drive }> = [];
    const session = (organizationId: string) => asTestDouble<ConnectedRuntimeClient>()({
      // Every Organization's Servers hold a signed rule for the branch, except Idle's.
      pushedBy: () => Effect.succeed(organizationId === idle ? [] : ["rule"]),
      drive: (drive: Drive) => Effect.sync(() => {
        drives.push({ organizationId, drive });
        return { rules: [], deploys: [] };
      }),
    });
    const runtime = asTestDouble<OrganizationRuntimeService>()({
      open: (organizationId: string) => Effect.succeed({ status: "connected" as const, connected: session(organizationId) }),
    });
    const run = (organizationId: string, ask: typeof push | typeof head = push) => harness.runEffect(runDrive(organizationId, ask).pipe(
      Effect.provideService(GithubApi, github.service),
      Effect.provideService(GithubAuthority, authority.service),
      Effect.provideService(OrganizationRuntime, runtime),
    ));

    expect(await run(lab)).toEqual({ skipped: "unlinked" });
    expect(await run(idle)).toEqual({ skipped: "no_rule" });
    // Neither its files nor a token for them: what no rule covers must not count against the read limit.
    expect(github.calls.filter((call) => call.path.includes("/contents/"))).toEqual([]);
    expect(authority.calls).toEqual([]);
    expect(drives).toEqual([]);

    expect(await run(shop)).toEqual({ report: { rules: [], deploys: [] } });
    expect(authority.calls).toEqual([{ operation: "readToken", input: 7 }]);
    expect(drives.map(({ organizationId, drive }) => ({ organizationId, reader: "reader" in drive ? drive.reader : null })))
      .toEqual([{ organizationId: shop, reader: "fake-read-token-7" }]);

    // The newest commit goes only through an installation that lists the repository, read by its GitHub ID.
    expect(await run(shop, head)).toEqual({ skipped: "unlinked" });
    await harness.runEffect(upsertCachedGithubRepositories({ installationId: 7, syncedAt: new Date(), repositories: [{
      id: REPOSITORY, name: "web", full_name: "acme/web", default_branch: "main", private: true, html_url: "https://github.com/acme/web", repo_updated_at: new Date().toISOString(),
    }] }));
    expect(await run(lab, head)).toEqual({ skipped: "unlinked" });
    expect(drives).toHaveLength(1);
    await run(shop, head);
    expect(drives.at(-1)).toMatchObject({ organizationId: shop, drive: { kind: "push", branch: "main", commit: HEAD } });
    drives.pop();

    limited = true;
    expect(await run(shop)).toEqual({ waitSeconds: 1500 });
    expect(drives).toHaveLength(1);
  } finally { await harness.stop(); }
});
