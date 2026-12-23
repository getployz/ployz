import { describe, expect, it } from "vitest";
import { READ_LIMITS, READ_SET } from "./policy.js";
import {
  APP_ID,
  CLIENT_SECRET,
  CODE,
  HEAD,
  INSTALLATION,
  REPOSITORY,
  USER_TOKEN,
  harness,
  json,
  tokenRequests,
  type Call,
  type StubRoutes,
} from "./test/harness.js";

const repo = `/repositories/${REPOSITORY}`;

/** A token for one repository, with every permission Cloud may read. */
const ONE = { installation_id: INSTALLATION, repository_ids: [REPOSITORY] };

const sent = (calls: readonly Call[], method: string, path: string) => calls.filter((call) => call.method === method && call.path === path);

describe("/v1/token", () => {
  const refused: [string, unknown][] = [
    ["actions: read", { installation_id: INSTALLATION, permissions: { actions: "read" } }],
    ["contents: write", { installation_id: INSTALLATION, permissions: { contents: "write" } }],
    ["actions: write", { installation_id: INSTALLATION, permissions: { actions: "write" } }],
    ["checks: write", { installation_id: INSTALLATION, permissions: { checks: "write" } }],
    ["administration: read", { installation_id: INSTALLATION, permissions: { administration: "read" } }],
    ["workflows: read", { installation_id: INSTALLATION, permissions: { workflows: "read" } }],
    ["an unknown permission", { installation_id: INSTALLATION, permissions: { not_a_permission: "read" } }],
    ["a level other than read", { installation_id: INSTALLATION, permissions: { contents: "admin" } }],
    ["read mixed with a write", { installation_id: INSTALLATION, permissions: { contents: "read", checks: "write" } }],
    ["empty permissions", { installation_id: INSTALLATION, permissions: {} }],
    ["a non-numeric installation ID", { installation_id: String(INSTALLATION) }],
    ["an extra body field", { installation_id: INSTALLATION, path: "/app/installations/11/access_tokens" }],
    ["more than 100 repositories", { installation_id: INSTALLATION, repository_ids: Array.from({ length: 101 }, (_, i) => i + 1) }],
    ["code across the whole installation", { installation_id: INSTALLATION, permissions: { contents: "read" } }],
    ["pull requests, whose diffs are code, across the whole installation", { installation_id: INSTALLATION, permissions: { metadata: "read", pull_requests: "read" } }],
    ["the whole read set across the whole installation", { installation_id: INSTALLATION }],
    ["code in two repositories at once", { installation_id: INSTALLATION, repository_ids: [1, 2], permissions: { contents: "read" } }],
    ["no repositories in a list", { installation_id: INSTALLATION, repository_ids: [] }],
  ];

  it.each(refused)("refuses %s with 400, an audit line and no token request", async (_, body) => {
    const minter = harness();
    const response = await minter.call("/v1/token", body);
    expect(response.status).toBe(400);
    expect(response.body["error"]).toBe("refused");
    expect(tokenRequests(minter.calls)).toEqual([]);
    expect(minter.audit).toEqual([expect.objectContaining({ route: "/v1/token", outcome: "refused", reason: expect.any(String) })]);
  });

  it("sends the read set explicitly when no permissions are asked", async () => {
    const minter = harness();
    const response = await minter.call("/v1/token", ONE);
    expect(response.status).toBe(200);
    expect(response.body).toEqual({ token: expect.stringMatching(/^ghs_/), expires_at: "2099-01-01T00:00:00Z" });
    const [request] = tokenRequests(minter.calls);
    expect(request?.path).toBe(`/app/installations/${INSTALLATION}/access_tokens`);
    expect(request?.body).toEqual({ permissions: READ_SET, repository_ids: [REPOSITORY] });
    expect(minter.audit[0]).toMatchObject({ outcome: "granted", installation_id: INSTALLATION, token_expires_at: "2099-01-01T00:00:00Z" });
  });

  it("narrows to the repositories and read permissions asked", async () => {
    const minter = harness();
    await minter.call("/v1/token", { installation_id: INSTALLATION, repository_ids: [REPOSITORY], permissions: { contents: "read" } });
    expect(tokenRequests(minter.calls)[0]?.body).toEqual({ repository_ids: [REPOSITORY], permissions: { contents: "read" } });
    expect(minter.audit[0]).toMatchObject({
      repository_ids: [REPOSITORY],
      permissions_asked: { contents: "read" },
      permissions_granted: { metadata: "read", contents: "read" },
    });
  });

  it("covers a whole installation with metadata alone, which lists its repositories", async () => {
    const minter = harness();
    expect((await minter.call("/v1/token", { installation_id: INSTALLATION, permissions: { metadata: "read" } })).status).toBe(200);
    expect(tokenRequests(minter.calls)[0]?.body).toEqual({ permissions: { metadata: "read" } });
  });

  describe("read limits", () => {
    const HOUR = 60 * 60_000;
    const { perInstallation, overall } = READ_LIMITS;
    type Minter = ReturnType<typeof harness>;
    const code = (installation: number, repository: number) => ({ installation_id: installation, repository_ids: [repository], permissions: { contents: "read" } });
    const read = async (minter: Minter, installation: number, repository: number) => (await minter.call("/v1/token", code(installation, repository))).status;
    const fill = async (minter: Minter, installation: number, count: number) => {
      const statuses = new Set<number>();
      for (let repository = 1; repository <= count; repository++) statuses.add(await read(minter, installation, repository));
      return [...statuses];
    };
    const alarms = (minter: Minter) => minter.audit.filter((line) => line.alarm !== undefined);

    it("alarms on an installation's 30th repository, and still grants it", async () => {
      const minter = harness();
      expect(await fill(minter, 1, perInstallation.alarm - 1)).toEqual([200]);
      expect(alarms(minter)).toEqual([]);
      expect(await read(minter, 1, 999)).toBe(200);
      expect(await read(minter, 1, 999)).toBe(200);
      expect(alarms(minter)).toEqual([expect.objectContaining({
        outcome: "granted", alarm: "reads_high", installation_id: 1, repository_ids: [999], installation_repositories_read: perInstallation.alarm,
      })]);
    });

    it("refuses an installation past its limit, says when to ask again, and serves everyone else", async () => {
      let now = Date.parse("2026-01-01T00:00:00Z");
      const minter = harness({}, {}, () => now);
      expect(await fill(minter, 1, perInstallation.refuse)).toEqual([200]);
      const mints = tokenRequests(minter.calls).length;
      now += HOUR / 4;

      expect(await minter.call("/v1/token", code(1, 999))).toMatchObject({ status: 429, body: { error: "read_limit", retry_after: 45 * 60 } });
      expect(tokenRequests(minter.calls)).toHaveLength(mints);
      expect(minter.audit.at(-1)).toMatchObject({
        outcome: "refused", alarm: "read_limit", installation_id: 1, repository_ids: [999], installation_repositories_read: perInstallation.refuse,
      });

      expect(await read(minter, 1, 1)).toBe(200);
      expect(await read(minter, 2, 1)).toBe(200);
      expect((await minter.call("/v1/token", { installation_id: 1, permissions: { metadata: "read" } })).status).toBe(200);
      now += 45 * 60_000;
      expect(await read(minter, 1, 999)).toBe(200);
    });

    it("alarms early and refuses late on what every installation reads together", async () => {
      const minter = harness();
      const each = perInstallation.alarm - 1;
      let installation = 0;
      for (let left: number = overall.alarm - 1; left > 0; left -= each) await fill(minter, ++installation, Math.min(left, each));
      expect(alarms(minter)).toEqual([]);
      expect(await read(minter, 500, 1)).toBe(200);
      expect(alarms(minter)).toEqual([expect.objectContaining({ outcome: "granted", alarm: "reads_high", repositories_read: overall.alarm })]);

      for (let left: number = overall.refuse - overall.alarm; left > 0; left -= perInstallation.refuse) {
        expect(await fill(minter, 1000 + left, Math.min(left, perInstallation.refuse))).toEqual([200]);
      }
      expect(await read(minter, 501, 1)).toBe(429);
      expect(minter.audit.at(-1)).toMatchObject({ alarm: "read_limit", installation_id: 501, repositories_read: overall.refuse });
    });

    it("counts a repository until its last token expires, not its first", async () => {
      let now = Date.parse("2026-01-01T00:00:00Z");
      const minter = harness({}, {}, () => now);
      await fill(minter, 1, perInstallation.refuse);
      now += HOUR - 1;
      await fill(minter, 1, perInstallation.refuse);
      now += 1;
      expect(await read(minter, 1, 999)).toBe(429);
    });

    it("gives back the place of a request GitHub failed, but not of a token already given", async () => {
      let down = false;
      const minter = harness({
        "POST /app/installations/1/access_tokens": () => down
          ? json({ message: "down" }, 503)
          : json({ token: "ghs_ok", expires_at: "2099-01-01T00:00:00Z", permissions: { metadata: "read", contents: "read" } }, 201),
      });
      await fill(minter, 1, perInstallation.refuse - 1);
      down = true;
      expect(await read(minter, 1, 998)).toBe(502);
      expect(await read(minter, 1, 1)).toBe(502);
      down = false;
      expect(await read(minter, 1, 999)).toBe(200);
      expect(await read(minter, 1, 998)).toBe(429);
    });

    it("never passes a limit with requests in parallel", async () => {
      const minter = harness();
      const statuses = await Promise.all(Array.from({ length: perInstallation.refuse + 20 }, (_, i) => read(minter, 1, i + 1)));
      expect(statuses.filter((status) => status === 200)).toHaveLength(perInstallation.refuse);
      expect(minter.audit.filter((line) => line.alarm === "reads_high")).toHaveLength(perInstallation.refuse - perInstallation.alarm + 1);
    });
  });

  it("returns no token when GitHub grants more than the read set", async () => {
    const minter = harness({
      [`POST /app/installations/${INSTALLATION}/access_tokens`]: () =>
        json({ token: "ghs_wider", expires_at: "2099-01-01T00:00:00Z", permissions: { contents: "write" } }, 201),
    });
    const response = await minter.call("/v1/token", ONE);
    expect(response).toEqual({ status: 502, body: { error: "github", operation: "installation_token_granted_more", failure: "overbroad" } });
    expect(JSON.stringify(response.body)).not.toContain("ghs_");
  });

  it("signs the token request with an App JWT", async () => {
    const minter = harness();
    await minter.call("/v1/token", ONE);
    const authorization = tokenRequests(minter.calls)[0]?.headers.get("authorization") ?? "";
    const payload = JSON.parse(Buffer.from(authorization.replace("Bearer ", "").split(".")[1] ?? "", "base64url").toString());
    expect(payload.iss).toBe(APP_ID);
    expect(payload.exp - payload.iat).toBe(600);
  });
});

describe("/v1/check", () => {
  const CHECK = "Ployz · ready to merge";
  const checkRuns = `${repo}/commits/${HEAD}/check-runs`;
  const check = {
    installation_id: INSTALLATION, repository_id: REPOSITORY, head_sha: HEAD, name: CHECK, external_id: "pr-3", status: "completed", conclusion: "success",
    details_url: "https://cloud.ployz.test/cloud/acme", output: { title: "Lands web", summary: "web 1.2" },
  };

  it("refuses a name outside the Ployz set", async () => {
    const minter = harness();
    const response = await minter.call("/v1/check", { ...check, name: "CI / tests" });
    expect(response.status).toBe(400);
    expect(minter.calls).toEqual([]);
  });

  it("refuses a conclusion without a completed status", async () => {
    const minter = harness();
    expect((await minter.call("/v1/check", { ...check, status: "in_progress" })).status).toBe(400);
  });

  it("creates the check when the commit has none of the App's", async () => {
    const minter = harness({
      [`GET ${checkRuns}`]: () => json({ check_runs: [{ id: 3, external_id: "pr-3", app: { id: 999 } }] }),
      [`POST ${repo}/check-runs`]: () => json({ id: 5 }, 201),
    });
    const response = await minter.call("/v1/check", check);
    expect(response.body).toEqual({ check_run_id: 5 });
    const [created] = sent(minter.calls, "POST", `${repo}/check-runs`);
    expect(created?.body).toEqual({
      name: CHECK, status: "completed", conclusion: "success", external_id: "pr-3", details_url: check.details_url, output: check.output, head_sha: HEAD,
    });
    expect(tokenRequests(minter.calls)[0]?.body).toEqual({ permissions: { checks: "write" }, repository_ids: [REPOSITORY] });
  });

  it("updates the App's existing check in place", async () => {
    const minter = harness({
      [`GET ${checkRuns}`]: () => json({ check_runs: [{ id: 4, external_id: "pr-3", app: { id: Number(APP_ID) } }] }),
      [`PATCH ${repo}/check-runs/4`]: () => json({ id: 4 }),
    });
    expect((await minter.call("/v1/check", check)).body).toEqual({ check_run_id: 4 });
    expect(sent(minter.calls, "POST", `${repo}/check-runs`)).toEqual([]);
  });

  it("updates in place a check posted without an external_id, which GitHub lists with an empty one", async () => {
    const minter = harness({
      [`GET ${checkRuns}`]: () => json({ check_runs: [{ id: 6, external_id: "", app: { id: Number(APP_ID) } }] }),
      [`PATCH ${repo}/check-runs/6`]: () => json({ id: 6 }),
    });
    const { external_id: _, ...unkeyed } = check;
    expect((await minter.call("/v1/check", unkeyed)).body).toEqual({ check_run_id: 6 });
    expect(sent(minter.calls, "POST", `${repo}/check-runs`)).toEqual([]);
  });
});

describe("/v1/comment", () => {
  const PULL = `${repo}/pulls/3`;
  const COMMENTS = `${repo}/issues/3/comments`;
  const MARKED = "<!-- ployz-preview -->\n";
  const comment = { installation_id: INSTALLATION, repository_id: REPOSITORY, number: 3, body: "[Deploy as a preview](https://cloud.ployz.test/cloud/acme/shop/previews/42/3)" };
  const ours = (id: number, body: string) => ({ id, body, performed_via_github_app: { id: Number(APP_ID) } });
  const pull = { [`GET ${PULL}`]: () => json({ number: 3 }) };

  it("posts the line after its marker, with a token that only writes pull requests on that repository", async () => {
    const minter = harness({
      ...pull,
      [`GET ${COMMENTS}`]: () => json([{ id: 1, body: `${MARKED}spoofed`, performed_via_github_app: { id: 999 } }, { id: 2, body: "LGTM", performed_via_github_app: null }]),
      [`POST ${COMMENTS}`]: () => json({ id: 5 }, 201),
    });
    expect((await minter.call("/v1/comment", comment)).body).toEqual({ comment_id: 5 });
    expect(sent(minter.calls, "POST", COMMENTS)[0]?.body).toEqual({ body: `${MARKED}${comment.body}` });
    expect(tokenRequests(minter.calls)[0]?.body).toEqual({ permissions: { pull_requests: "write" }, repository_ids: [REPOSITORY] });
  });

  it("edits its own comment in place, and leaves it be when it already says the same", async () => {
    let body = `${MARKED}[Open preview](https://web.pr-3.acme.ployz.test) https://web.pr-3.acme.ployz.test`;
    const minter = harness({
      ...pull,
      [`GET ${COMMENTS}`]: () => json([ours(7, body)]),
      [`PATCH ${repo}/issues/comments/7`]: (call) => {
        body = (call.body as { body: string }).body;
        return json({ id: 7 });
      },
    });
    expect((await minter.call("/v1/comment", comment)).body).toEqual({ comment_id: 7 });
    expect(body).toBe(`${MARKED}${comment.body}`);
    await minter.call("/v1/comment", comment);
    expect(sent(minter.calls, "PATCH", `${repo}/issues/comments/7`)).toHaveLength(1);
    expect(sent(minter.calls, "POST", COMMENTS)).toEqual([]);
  });

  it("deletes its own comment when asked for no line, and only its own", async () => {
    const minter = harness({
      ...pull,
      [`GET ${COMMENTS}`]: () => json([{ id: 6, body: `${MARKED}a person quoting it`, user: { login: "ada" } }, ours(7, `${MARKED}old`)]),
      [`DELETE ${repo}/issues/comments/7`]: () => ({ status: 204 }),
    });
    const { body: _, ...none } = comment;
    expect((await minter.call("/v1/comment", none)).body).toEqual({ comment_id: null });
    expect(minter.calls.filter((call) => call.method === "DELETE").map((call) => call.path)).toEqual([`${repo}/issues/comments/7`]);
  });

  it("refuses more than one line, so a comment can't grow into a page", async () => {
    const minter = harness(pull);
    expect((await minter.call("/v1/comment", { ...comment, body: "line\n\n# Heading" })).status).toBe(400);
    expect(minter.calls).toEqual([]);
  });

  it("never comments on an issue", async () => {
    const minter = harness({ [`GET ${COMMENTS}`]: () => json([]), [`POST ${COMMENTS}`]: () => json({ id: 5 }, 201) });
    expect((await minter.call("/v1/comment", comment)).status).toBe(502);
    expect(sent(minter.calls, "POST", COMMENTS)).toEqual([]);
  });

  it("passes GitHub's refusal of the permission through, so Cloud can fall back to the check", async () => {
    const minter = harness({ "POST /app/installations/11/access_tokens": () => json({ message: "The permissions requested are not granted to this installation." }, 422) });
    expect((await minter.call("/v1/comment", comment)).body).toEqual({ error: "github", operation: "installation_token", failure: "status", status: 422 });
  });
});

describe("/v1/connect", () => {
  const connectRoutes: StubRoutes = {
    "POST /login/oauth/access_token": (call) => {
      const body = call.body as Record<string, string>;
      return body["client_secret"] === CLIENT_SECRET && body["code"] === CODE ? json({ access_token: USER_TOKEN, token_type: "bearer" }) : json({ error: "bad_verification_code" });
    },
    "GET /user": (call) => call.headers.get("authorization") === `Bearer ${USER_TOKEN}` ? json({ login: "Octo" }) : json({}, 401),
    "GET /user/installations": () => json({
      installations: [
        { id: 1, account: { login: "acme", type: "Organization", avatar_url: null }, suspended_at: null },
        { id: 2, account: { login: "octo", type: "User", avatar_url: "https://avatars.test/2" }, suspended_at: null },
        { id: 3, account: { login: "other", type: "Organization", avatar_url: null }, suspended_at: "2026-01-01T00:00:00Z" },
        { id: 4, account: { login: "sso", type: "Organization", avatar_url: null }, suspended_at: null },
      ],
    }),
    "GET /user/memberships/orgs/acme": () => json({ state: "active", role: "admin" }),
    "GET /user/memberships/orgs/sso": () => json({ message: "Resource protected by organization SAML enforcement." }, 403),
  };

  it("returns the login and installations, unknown where GitHub won't say who administers one, and never the user token", async () => {
    const minter = harness(connectRoutes);
    const response = await minter.call("/v1/connect", { code: CODE });
    expect(response.body).toEqual({
      login: "Octo",
      installations: [
        { id: 1, account: { login: "acme", type: "Organization", avatar_url: null }, suspended_at: null, administers: true },
        { id: 2, account: { login: "octo", type: "User", avatar_url: "https://avatars.test/2" }, suspended_at: null, administers: true },
        { id: 3, account: { login: "other", type: "Organization", avatar_url: null }, suspended_at: "2026-01-01T00:00:00Z", administers: false },
        { id: 4, account: { login: "sso", type: "Organization", avatar_url: null }, suspended_at: null, administers: null },
      ],
    });
    expect(JSON.stringify([response, minter.audit])).not.toContain(USER_TOKEN);
    expect(JSON.stringify([response, minter.audit])).not.toContain(CODE);
  });

  it("fails without echoing the code when GitHub refuses it", async () => {
    const minter = harness(connectRoutes);
    const response = await minter.call("/v1/connect", { code: "wrong-code" });
    expect(response).toMatchObject({ status: 502, body: { error: "github", operation: "exchange_user_code" } });
  });
});

describe("/v1/installation", () => {
  it("returns the installation's URL and permissions", async () => {
    const minter = harness({
      [`GET /app/installations/${INSTALLATION}`]: () => json({ id: INSTALLATION, html_url: "https://github.test/settings/installations/11", permissions: { checks: "write" }, access_tokens_url: "x" }),
    });
    const response = await minter.call("/v1/installation", { installation_id: INSTALLATION });
    expect(response.body).toStrictEqual({ url: "https://github.test/settings/installations/11", permissions: { checks: "write" } });
  });
});

describe("the request", () => {
  it.each(["/v1/logs", "/v1/workflow", "/v1/runs", "/v1/run", "/v1/rerun", "/v1/dispatch", "/v1/cancel"])("refuses the unknown route %s and audits it", async (path) => {
    const minter = harness();
    const response = await minter.call(path, { installation_id: INSTALLATION, repository_id: REPOSITORY, run_id: 7 });
    expect(response.status).toBe(404);
    expect(minter.calls).toEqual([]);
    expect(minter.audit[0]).toMatchObject({ route: path, outcome: "refused", reason: "unknown route" });
  });

  it("refuses a caller the transport didn't authenticate", async () => {
    const minter = harness();
    const response = await minter.handle({ method: "POST", path: "/v1/token", caller: null, body: { installation_id: INSTALLATION } });
    expect(response.status).toBe(403);
    expect(minter.calls).toEqual([]);
    expect(minter.audit[0]).toMatchObject({ caller: "unauthenticated", outcome: "refused" });
  });

  it("refuses a method other than POST", async () => {
    const minter = harness();
    expect((await minter.handle({ method: "GET", path: "/v1/token", caller: "test", body: undefined })).status).toBe(405);
  });

  it("passes GitHub's status and retry hint through, without its body", async () => {
    const minter = harness({
      [`POST /app/installations/${INSTALLATION}/access_tokens`]: () => new Response(JSON.stringify({ message: "rate limited" }), { status: 429, headers: { "retry-after": "30" } }),
    });
    const response = await minter.call("/v1/token", ONE);
    expect(response).toEqual({ status: 502, body: { error: "github", operation: "installation_token", failure: "status", status: 429, retry_after: 30 } });
    expect(minter.audit[0]).toMatchObject({ outcome: "failed", github_status: 429 });
  });

  it("tells a GitHub that never answered apart from one that answered a shape it can't read", async () => {
    const mint = `POST /app/installations/${INSTALLATION}/access_tokens`;
    const down = harness({ [mint]: () => { throw new TypeError("fetch failed"); } });
    expect(await down.call("/v1/token", ONE))
      .toEqual({ status: 502, body: { error: "github", operation: "installation_token", failure: "unreachable" } });
    const garbled = harness({ [mint]: () => json({ token: 7 }, 201) });
    expect(await garbled.call("/v1/token", ONE))
      .toEqual({ status: 502, body: { error: "github", operation: "installation_token", failure: "unreadable" } });
  });

  it("reads a body cut off after its headers as unreachable, and a whole body that doesn't parse as unreadable", async () => {
    const mint = `POST /app/installations/${INSTALLATION}/access_tokens`;
    const cutOff = () => new Response(new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(new TextEncoder().encode("{\"tok"));
        controller.error(new TypeError("terminated"));
      },
    }), { status: 201 });
    expect(await harness({ [mint]: cutOff }).call("/v1/token", ONE))
      .toEqual({ status: 502, body: { error: "github", operation: "installation_token", failure: "unreachable" } });
    expect(await harness({ [mint]: () => new Response("{\"tok", { status: 201 }) }).call("/v1/token", ONE))
      .toEqual({ status: 502, body: { error: "github", operation: "installation_token", failure: "unreadable" } });
  });
});

describe("the minter's own tokens", () => {
  const comments = `${repo}/issues/3/comments`;
  const commentRoutes: StubRoutes = { [`GET ${repo}/pulls/3`]: () => json({ number: 3 }), [`GET ${comments}`]: () => json([]) };
  const ask = (minter: ReturnType<typeof harness>) => minter.call("/v1/comment", { installation_id: INSTALLATION, repository_id: REPOSITORY, number: 3 });

  it("mints once per repository and route, and reuses it", async () => {
    const minter = harness({
      ...commentRoutes,
      [`GET ${repo}/commits/${HEAD}/check-runs`]: () => json({ check_runs: [] }),
      [`POST ${repo}/check-runs`]: () => json({ id: 5 }, 201),
    });
    await ask(minter);
    await ask(minter);
    await minter.call("/v1/check", {
      installation_id: INSTALLATION, repository_id: REPOSITORY, head_sha: HEAD, name: "Ployz · ready to merge", status: "completed", conclusion: "success",
    });
    const mints = tokenRequests(minter.calls).map((call) => call.body);
    expect(mints).toEqual([
      { permissions: { pull_requests: "write" }, repository_ids: [REPOSITORY] },
      { permissions: { checks: "write" }, repository_ids: [REPOSITORY] },
    ]);
  });

  it("mints again within ten minutes of the token's expiry", async () => {
    let now = Date.parse("2099-01-01T00:00:00Z") - 11 * 60_000;
    const minter = harness(commentRoutes, {}, () => now);
    await ask(minter);
    await ask(minter);
    expect(tokenRequests(minter.calls)).toHaveLength(1);
    now += 2 * 60_000;
    await ask(minter);
    expect(tokenRequests(minter.calls)).toHaveLength(2);
  });

  it("mints again after GitHub refuses the kept token", async () => {
    let revoked = false;
    const minter = harness({ ...commentRoutes, [`GET ${comments}`]: () => revoked ? json({ message: "Bad credentials" }, 401) : json([]) });
    expect((await ask(minter)).status).toBe(200);
    revoked = true;
    expect((await ask(minter)).status).toBe(502);
    revoked = false;
    expect((await ask(minter)).status).toBe(200);
    expect(tokenRequests(minter.calls)).toHaveLength(2);
  });

  it("mints again after a mint fails", async () => {
    let failing = true;
    const mint = `POST /app/installations/${INSTALLATION}/access_tokens`;
    const minter = harness({
      ...commentRoutes,
      [mint]: () => failing
        ? json({ message: "down" }, 503)
        : json({ token: "ghs_stub", expires_at: "2099-01-01T00:00:00Z", permissions: { pull_requests: "write", metadata: "read" } }, 201),
    });
    expect((await ask(minter)).status).toBe(502);
    failing = false;
    expect((await ask(minter)).status).toBe(200);
    expect(tokenRequests(minter.calls)).toHaveLength(2);
  });
});
