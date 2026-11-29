import { it } from "@effect/vitest";
import { InngestTestEngine } from "@inngest/test";
import type { ConfigCommand, JsonValue, ConfigTrusted } from "@ployz/sdk";
import { Effect } from "effect";
import { Inngest } from "inngest";
import { expect, vi } from "vitest";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import { createStorePullRequest } from "#/modules/config-store/store-github.inngest";
import { unlinkGithubInstallation } from "#/modules/github/github.repository";
import { githubPullRequestReceived } from "#/modules/github/github.events";
import { makeInngestEffectRunner } from "#/modules/inngest/run.server";
import { fakeGithubApiBy, fakeGithubAuthority } from "#/test/fake-github";
import { enrollStoreServer, seedStoreOrganization, seedStoreGitService, storeTestCloud } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000c001";
const PROJECT = "00000000-0000-4000-8000-00000000c002";
const ENVIRONMENT = "00000000-0000-4000-8000-00000000c003";
const SERVICE = "00000000-0000-4000-8000-00000000c004";
const HEAD = "1".repeat(40);
const here = { project: null, environment: null };

type PullState = { state: "open" | "closed"; updated_at: string };

/** GitHub with `acme/web` (42) through installation 7: pull request 5 as `pull` says. */
function github(pull: PullState) {
  return fakeGithubApiBy(({ path }): JsonValue => path.endsWith("/pulls/5")
    ? {
      number: 5, title: "Add search", user: { id: 7, login: "ada", type: "User" }, head: { ref: "search", sha: HEAD, repo: { id: 42 } },
      base: { ref: "main" }, merged: false, merge_commit_sha: null, commits: 1, ...pull,
    }
    : { id: 42, full_name: "acme/web", private: true });
}

const checksInto = (posted: unknown[]) => fakeGithubAuthority({
  postCheck: (check) => {
    posted.push(check);
    return Effect.succeed({ checkRunId: 99 });
  },
});

const delivery = (id: string) => ({
  name: githubPullRequestReceived.name,
  data: {
    kind: "pull_request", action: "opened", installationId: 7, repositoryId: 42, number: 5, headRepositoryId: 42,
    headSha: HEAD, deliveryId: id, pullRequestKey: "7:42:5",
  },
});

it.live(
  "pull requests reach the Store: Cloud reads each once as the installation, and a late open never reopens a closed one",
  () =>
    Effect.gen(function* () {
      const pull: PullState = { state: "open", updated_at: "2026-09-29T10:00:00Z" };
      const posted: unknown[] = [];
      const checks = new Inngest({ id: "store-pull-request-checks" });
      const requested: unknown[] = [];
      vi.spyOn(checks, "send").mockImplementation(async (event) => {
        requested.push(event);
        return { ids: [] };
      });
      const githubApi = github(pull);
      const services = yield* storeTestCloud({ github: githubApi.service, authority: checksInto(posted).service, inngest: checks });
      yield* Effect.all([seedStoreOrganization(ORGANIZATION), enrollStoreServer(ORGANIZATION)]).pipe(Effect.provide(services));
      const store = yield* cloudStore.pipe(Effect.provide(services));
      const write = (command: ConfigCommand, trusted?: ConfigTrusted) =>
        Effect.promise(() => store.write(ORGANIZATION, command, trusted));
      yield* seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }).pipe(Effect.provide(services));
      yield* write({ command: "publish", environment: here, version: null, accept_volume_loss: [] });
      yield* write({
        command: "set_pr_plan", project: null, repository: "acme/web", start_from: "production",
      });

      const runner: Parameters<typeof createStorePullRequest>[1] = makeInngestEffectRunner((program) => Effect.runPromise(program.pipe(
        Effect.provide(services))));
      const inngest = new Inngest({ id: "store-pull-request-test" });
      const dispatched: string[] = [];
      const sent: unknown[] = [];
      const run = (id: string) => Effect.promise(async () => {
        const { result, ctx } = await new InngestTestEngine({
          function: createStorePullRequest(inngest, runner),
          events: [delivery(id)],
          steps: [
            { id: "dispatch", handler: () => dispatched.push(id) },
          ],
        }).execute();
        sent.push(...ctx.step.sendEvent.mock.calls.map((call) => call[1]));
        return result as { admitted: string[]; removals: string[]; check: string };
      });
      const open = () => Effect.promise(async () => {
        const view = await store.read(ORGANIZATION, { query: "pull_request", repository_id: 42, number: 5 });
        return "pull_request" in view ? view.pull_request?.open : undefined;
      });

      // Opened: the Store keeps its facts. Only a preview deploys a pull request, and none is on.
      const opened = yield* run("open");
      expect(opened.admitted).toEqual([]);
      expect(opened.check).toBe("skipped");
      expect(dispatched).toEqual([]);
      // Cloud reads the pull request as itself, once for all linked Organizations.
      expect(githubApi.calls.filter((call) => call.path.endsWith("/pulls/5")).map((call) => call.access))
        .toEqual([{ type: "installation", installationId: 7 }]);
      expect(sent).toEqual([]);
      expect(yield* open()).toBe(true);
      expect(posted).toEqual([]);

      Object.assign(pull, { state: "closed", updated_at: "2026-09-29T11:00:00Z" });
      expect((yield* run("close")).check).toBe("skipped");
      expect(yield* open()).toBe(false);

      // GitHub's older open, read late, never brings it back.
      Object.assign(pull, { state: "open", updated_at: "2026-09-29T10:30:00Z" });
      expect((yield* run("late")).admitted).toEqual([]);
      expect(yield* open()).toBe(false);

      expect(yield* unlinkGithubInstallation({ organizationId: ORGANIZATION, installationId: 7 }).pipe(Effect.provide(services))).toBe(true);
      const checksBefore = posted.length;
      Object.assign(pull, { state: "open", updated_at: "2026-09-29T14:00:00Z" });
      expect(yield* run("unlinked")).toMatchObject({ admitted: [], removals: [], check: "skipped" });
      expect(posted).toHaveLength(checksBefore);
    }),
  60_000,
);
