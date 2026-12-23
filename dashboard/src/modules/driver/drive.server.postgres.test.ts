import { randomUUID } from "node:crypto";
import type { Drive } from "@ployz/sdk";
import { Effect } from "effect";
import { expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { GithubAuthority } from "#/modules/github/github-authority.server";
import { GithubApi, GithubReadLimited } from "#/modules/github/github-observation.api";
import { linkGithubInstallation } from "#/modules/github/github.repository";
import { type ConnectedRuntimeClient, OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { fakeGithubApiBy, fakeGithubAuthority } from "#/test/fake-github";
import { startPostgresTestHarness } from "#/test/postgres";
import { runDrive } from "./drive.server";

const REPOSITORY = 42;
const push = { kind: "push", installationId: 7, repositoryId: REPOSITORY, repository: "acme/web", branch: "main", commit: "a".repeat(40) } as const;

it("reads a pushed repository's code only for an Organization whose rule covers it and whose link can still read it, and waits out a read limit", async () => {
  const harness = await startPostgresTestHarness();
  try {
    const [shop, lab, idle] = [randomUUID(), randomUUID(), randomUUID()];
    await harness.pool.query("insert into organization(id,name,slug) values($1,'Shop','shop'),($2,'Lab','lab'),($3,'Idle','idle')", [shop, lab, idle]);
    await harness.pool.query("insert into github_installation(installation_id,account_login,account_type) values(7,'acme','Organization')");
    // Lab was linked by mallory, who has since left acme on GitHub and reads nothing there.
    for (const [organizationId, login] of [[shop, "ada"], [lab, "mallory"], [idle, "ada"]] as const) {
      await harness.runEffect(linkGithubInstallation({ organizationId, installationId: 7, connectedByUserId: null, connectedGithubLogin: login }));
    }
    const github = fakeGithubApiBy((request) =>
      request.path === `/repositories/${REPOSITORY}/collaborators/ada/permission` ? { permission: "admin" } : undefined);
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
        return { deploys: [] };
      }),
    });
    const runtime = asTestDouble<OrganizationRuntimeService>()({
      open: (organizationId: string) => Effect.succeed({ status: "connected" as const, connected: session(organizationId) }),
    });
    const run = (organizationId: string) => harness.runEffect(runDrive(organizationId, push).pipe(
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

    expect(await run(shop)).toEqual({ report: { deploys: [] } });
    expect(authority.calls).toEqual([{ operation: "readToken", input: 7 }]);
    expect(drives.map(({ organizationId, drive }) => ({ organizationId, reader: "reader" in drive ? drive.reader : null })))
      .toEqual([{ organizationId: shop, reader: "fake-read-token-7" }]);

    limited = true;
    expect(await run(shop)).toEqual({ waitSeconds: 1500 });
    expect(drives).toHaveLength(1);
  } finally { await harness.stop(); }
});
