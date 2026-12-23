import { ConfigProvider, Effect, Layer } from "effect";
import { TestClock } from "effect/testing";
import { afterEach, describe, expect, it, vi } from "vitest";
import { githubLacksPermission } from "./github-observation.api";
import {
  GithubAuthority, GithubAuthorityLive, type GithubAuthorityService,
} from "./github-authority.server";
import { testConfigEnvironment, testConfigLayer } from "#/test/config-environment";
import { AppConfig } from "#/server/config.server";
import { encodePublicError } from "#/server/public-error";

type Sent = { url: URL; method: string; headers: Headers; body: unknown };

/** GitHub, or the minter, answering each request with what `answer` gives for it; `sent` keeps every request. */
function serve(answer: (request: Sent) => Response | undefined) {
  const sent: Sent[] = [];
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = new Request(input, init);
    const text = await request.text();
    const recorded = { url: new URL(request.url), method: request.method, headers: request.headers, body: text === "" ? undefined : JSON.parse(text) };
    sent.push(recorded);
    return answer(recorded) ?? Response.json({ message: "Not Found" }, { status: 404 });
  });
  return sent;
}

afterEach(() => {
  vi.unstubAllGlobals();
});

// AppConfig requires a database URL; nothing here connects to it.
const DATABASE_URL = "postgres://postgres:postgres@127.0.0.1:9/ployz_cloud";
const keyless = () => Object.fromEntries(Object.entries({ ...testConfigEnvironment(), DATABASE_URL })
  .filter(([name]) => name !== "GITHUB_APP_PRIVATE_KEY" && name !== "GITHUB_APP_CLIENT_SECRET"));
const minterUrl = "https://abc123.lambda-url.eu-central-1.on.aws";
const minterConfig = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
  env: { ...keyless(), GITHUB_CLIENT_ID: "Ov23liAbCdEf0123456789", GITHUB_MINTER_URL: minterUrl, GITHUB_MINTER_ACCESS_KEY_ID: "AKIAEXAMPLE", GITHUB_MINTER_SECRET_ACCESS_KEY: "minter-secret" },
}))));

const withAuthority = <A>(config: Layer.Layer<AppConfig, unknown>, use: (authority: GithubAuthorityService) => Effect.Effect<A, unknown>) =>
  Effect.runPromise(Effect.gen(function* () { return yield* use(yield* GithubAuthority); }).pipe(Effect.provide(GithubAuthorityLive.pipe(Layer.provide(config)))));
const local = <A>(use: (authority: GithubAuthorityService) => Effect.Effect<A, unknown>) => withAuthority(testConfigLayer({ DATABASE_URL }), use);
const viaMinter = <A>(use: (authority: GithubAuthorityService) => Effect.Effect<A, unknown>) => withAuthority(minterConfig, use);

const token = (permissions: Record<string, string>) => Response.json({ token: "minted", expires_at: "2099-01-01T00:00:00Z", permissions });
const minted = (sent: Sent[]) => sent.filter((request) => request.url.pathname.endsWith("/access_tokens")).map((request) => request.body);
const HEAD = "c".repeat(40);
const CODE = { repositoryId: 42, permission: "contents" } as const;

/** Repositories whose pull request 3 has no comment yet, where the App's one comment is created. */
function commentable() {
  return serve(({ url, method }) => {
    if (url.pathname.endsWith("/access_tokens")) return token({ pull_requests: "write", checks: "write" });
    if (/^\/repositories\/\d+\/issues\/3\/comments$/.test(url.pathname)) return method === "GET" ? Response.json([]) : Response.json({ id: 5 });
    if (/^\/repositories\/\d+\/commits\/[0-9a-f]+\/check-runs$/.test(url.pathname)) return Response.json({ check_runs: [] });
    if (/^\/repositories\/\d+\/check-runs$/.test(url.pathname)) return Response.json({ id: 9 });
    return undefined;
  });
}

const comment = (repositoryId: number) => ({ installationId: 7, repositoryId, number: 3, line: "x" });
const check = { installationId: 7, repositoryId: 42, headSha: HEAD, name: "Ployz · ready to merge", externalId: "e", conclusion: "success", detailsUrl: "https://cloud.ployz.test/x", title: "t", summary: "s" } as const;

describe("the App's authority held in Cloud", () => {
  it("asks GitHub for one permission on one repository, or metadata across the installation", async () => {
    const sent = serve(({ url }) => url.pathname === "/app/installations/7/access_tokens" ? token({ metadata: "read" }) : undefined);
    await local((authority) => Effect.all([authority.readToken(7, { repositoryId: null, permission: "metadata" }), authority.readToken(7, CODE)]));
    expect(minted(sent)).toEqual([{ permissions: { metadata: "read" } }, { permissions: { contents: "read" }, repository_ids: [42] }]);
    expect(sent[0]?.headers.get("authorization")).toMatch(/^Bearer [\w-]+\.[\w-]+\.[\w-]+$/);
  });

  it("reads a repository the installation no longer grants as not found, and a permission it never accepted as lacking", async () => {
    serve(({ url }) => {
      if (url.pathname === "/app/installations/7") return Response.json({ html_url: "https://github.com/settings/installations/7", permissions: { contents: "read", metadata: "read" } });
      return url.pathname === "/app/installations/7/access_tokens" ? Response.json({ message: "Unprocessable" }, { status: 422 }) : undefined;
    });
    expect(await local((authority) => authority.readToken(7, CODE).pipe(Effect.flip))).toMatchObject({ code: "not_found" });
    const lacking = await local((authority) => authority.readToken(7, { repositoryId: 42, permission: "checks" }).pipe(Effect.flip));
    expect(lacking).toMatchObject({ code: "request_failed", status: 422 });
    expect(githubLacksPermission(lacking)).toBe(true);
  });

  it("keeps an operation's token for its repository, and mints again for another need", async () => {
    const sent = commentable();
    await local((authority) => Effect.all([
      authority.postComment(comment(42)),
      authority.postComment(comment(42)),
      authority.postCheck(check),
    ]));
    expect(minted(sent)).toEqual([{ permissions: { pull_requests: "write" }, repository_ids: [42] }, { permissions: { checks: "write" }, repository_ids: [42] }]);
  });

  it("mints an operation's token per repository, and again once the kept one nears expiry", async () => {
    const sent = commentable();
    await local((authority) => Effect.gen(function* () {
      yield* authority.postComment(comment(42));
      yield* authority.postComment(comment(43));
      yield* TestClock.adjust("49 minutes");
      yield* authority.postComment(comment(42));
      yield* TestClock.adjust("2 minutes");
      yield* authority.postComment(comment(42));
    }).pipe(Effect.provide(TestClock.layer())));
    expect(minted(sent)).toEqual([
      { permissions: { pull_requests: "write" }, repository_ids: [42] },
      { permissions: { pull_requests: "write" }, repository_ids: [43] },
      { permissions: { pull_requests: "write" }, repository_ids: [42] },
    ]);
  });

  it("refuses a read token GitHub granted more than asked", async () => {
    serve(({ url }) => url.pathname === "/app/installations/7/access_tokens" ? token({ contents: "read", checks: "read" }) : undefined);
    await expect(local((authority) => authority.readToken(7, CODE))).rejects.toMatchObject({ code: "invalid_response", operation: "installation_token" });
  });

  it("reads every page of a person's installations and whether they own each account", async () => {
    const reached = Array.from({ length: 130 }, (_, index) => ({
      id: index + 1, account: { login: index === 0 ? "ada" : `org-${index}`, type: index === 0 ? "User" : "Organization", avatar_url: null }, suspended_at: null,
    }));
    const sent = serve(({ url, method }) => {
      if (url.pathname === "/login/oauth/access_token" && method === "POST") return Response.json({ access_token: "user-token" });
      if (url.pathname === "/user") return Response.json({ login: "ada" });
      if (url.pathname === "/user/installations") {
        const page = Number(url.searchParams.get("page"));
        return Response.json({ installations: reached.slice((page - 1) * 100, page * 100) });
      }
      if (url.pathname === "/user/memberships/orgs/org-1") return Response.json({ state: "active", role: "admin" });
      if (url.pathname === "/user/memberships/orgs/org-2") return Response.json({ message: "Resource protected by organization SAML enforcement." }, { status: 403 });
      if (url.pathname.startsWith("/user/memberships/orgs/")) return Response.json({ state: "active", role: "member" });
      return undefined;
    });
    const user = await local((authority) => authority.connect("code-1"));
    expect(user.login).toBe("ada");
    expect(user.installations).toHaveLength(130);
    expect(user.installations.filter((installation) => installation.administers).map((installation) => installation.id)).toEqual([1, 2]);
    expect(user.installations.filter((installation) => installation.administers === null).map((installation) => installation.id)).toEqual([3]);
    expect(sent.filter((request) => request.url.pathname === "/user/installations").map((request) => request.url.searchParams.get("page"))).toEqual(["1", "2"]);
    expect(sent[0]?.url.origin).toBe("https://github.com");
    expect(sent[0]?.headers.get("accept")).toBe("application/json");
    expect(sent[0]?.body).toMatchObject({ code: "code-1" });
  });

  it("writes the App's one comment on a pull request in place, never another's, and takes it down", async () => {
    const MARKED = "<!-- ployz-preview -->\n";
    let comments = [
      { id: 1, body: `${MARKED}another App's`, performed_via_github_app: { id: 999 } },
      { id: 2, body: `${MARKED}a person quoting it`, performed_via_github_app: null },
      { id: 3, body: `${MARKED}[Deploy as a preview](https://cloud.ployz.test/x)`, performed_via_github_app: { id: 4242 } },
    ];
    const sent = serve(({ url, method, body }) => {
      if (url.pathname === "/app/installations/7/access_tokens") return token({ pull_requests: "write" });
      if (url.pathname === "/repositories/42/issues/3/comments" && method === "GET") return Response.json(comments);
      if (url.pathname === "/repositories/42/issues/comments/3" && method === "PATCH") {
        comments = comments.map((each) => each.id === 3 ? { ...each, body: (body as { body: string }).body } : each);
        return Response.json({ id: 3 });
      }
      if (url.pathname === "/repositories/42/issues/comments/3" && method === "DELETE") return new Response(null, { status: 204 });
      return undefined;
    });
    const line = "[Open preview](https://web.pr-3.acme.ployz.app/) https://web.pr-3.acme.ployz.app/";
    await withAuthority(testConfigLayer({ DATABASE_URL, GITHUB_APP_ID: "4242" }), (authority) => Effect.gen(function* () {
      expect(yield* authority.postComment({ installationId: 7, repositoryId: 42, number: 3, line })).toEqual({ commentId: 3 });
      expect(yield* authority.postComment({ installationId: 7, repositoryId: 42, number: 3, line })).toEqual({ commentId: 3 });
      expect(yield* authority.postComment({ installationId: 7, repositoryId: 42, number: 3, line: null })).toEqual({ commentId: null });
    }));
    expect(comments.find((each) => each.id === 3)?.body).toBe(`${MARKED}${line}`);
    expect(sent.filter((request) => request.method !== "GET" && !request.url.pathname.endsWith("/access_tokens")).map((request) => [request.method, request.url.pathname]))
      .toEqual([["PATCH", "/repositories/42/issues/comments/3"], ["DELETE", "/repositories/42/issues/comments/3"]]);
    expect(minted(sent)).toEqual([{ permissions: { pull_requests: "write" }, repository_ids: [42] }]);
  });

  it("tries a mint again when GitHub cut its body short or answered a bare 403", async () => {
    serve(() => new Response("{\"tok", { status: 201 }));
    await expect(local((authority) => authority.readToken(7, CODE))).rejects.toMatchObject({ code: "request_failed", retriable: true });
    serve(() => new Response("", { status: 403 }));
    await expect(local((authority) => authority.readToken(7, CODE))).rejects.toMatchObject({ code: "request_failed", status: 403, retriable: true });
  });
});

/** What the minter answers when a route fails: its refusal, GitHub's failure, or its own. */
type MinterAnswer =
  | { readonly error: "refused"; readonly reason: string }
  | { readonly error: "github"; readonly operation: string; readonly failure: "status"; readonly status: number; readonly retry_after?: number }
  | { readonly error: "github"; readonly operation: string; readonly failure: "unreachable" | "unreadable" | "overbroad" }
  | { readonly error: "internal" }
  | { readonly message: string };

describe("the App's authority held by the minter", () => {
  it("signs each request for the minter's Lambda Function URL, and sends the token's scope as given", async () => {
    const sent = serve(() => Response.json({ token: "minted", expires_at: "2099-01-01T00:00:00Z" }));
    expect(await viaMinter((authority) => authority.readToken(7, CODE))).toBe("minted");
    const [request] = sent;
    expect(request?.url.href).toBe(`${minterUrl}/v1/token`);
    expect(request?.method).toBe("POST");
    expect(request?.headers.get("authorization")).toMatch(/^AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE\/\d{8}\/eu-central-1\/lambda\/aws4_request, SignedHeaders=[^,]+, Signature=[0-9a-f]{64}$/);
    expect(request?.headers.get("x-amz-date")).toMatch(/^\d{8}T\d{6}Z$/);
    expect(request?.body).toEqual({ installation_id: 7, repository_ids: [42], permissions: { contents: "read" } });
  });

  it("lists what an installation grants with a metadata token that names no repository", async () => {
    const sent = serve(() => Response.json({ token: "minted", expires_at: "2099-01-01T00:00:00Z" }));
    await viaMinter((authority) => authority.readToken(7, { repositoryId: null, permission: "metadata" }));
    expect(sent.map((request) => request.body)).toEqual([{ installation_id: 7, permissions: { metadata: "read" } }]);
  });

  it("tells a job how long the minter's read limit lasts, and a person to try again later", async () => {
    serve(() => Response.json({ error: "read_limit", reason: "over 100 repositories of one installation in an hour", retry_after: 1500 }, { status: 429 }));
    const limited = await viaMinter((authority) => authority.readToken(7, CODE).pipe(Effect.flip));
    expect(limited).toMatchObject({ code: "read_limit", retriable: true, retryAfterSeconds: 1500 });
    expect(encodePublicError(limited)).toMatchObject({ code: "RATE_LIMITED", message: expect.stringContaining("Try again in 25 minutes") });
  });

  it("reads the minter's answers as the errors GitHub itself would have given", async () => {
    const cancel = (status: number, body: MinterAnswer) => {
      serve(() => Response.json(body, { status }));
      return viaMinter((authority) => authority.postComment(comment(42)));
    };
    await expect(cancel(400, { error: "refused", reason: "not the App's comment" }))
      .rejects.toMatchObject({ code: "refused", operation: "create_comment", retriable: false, message: expect.stringContaining("not the App's comment") });
    await expect(cancel(502, { error: "github", operation: "create_comment", failure: "status", status: 404 })).rejects.toMatchObject({ code: "not_found", status: 404, retriable: false });
    await expect(cancel(502, { error: "github", operation: "create_comment", failure: "status", status: 503 })).rejects.toMatchObject({ code: "request_failed", retriable: true });
    await expect(cancel(502, { error: "github", operation: "create_comment", failure: "status", status: 403, retry_after: 60 }))
      .rejects.toMatchObject({ retriable: true, retryAfterSeconds: 60 });
    await expect(cancel(502, { error: "github", operation: "create_comment", failure: "status", status: 403 })).rejects.toMatchObject({ retriable: false });
    await expect(cancel(502, { error: "github", operation: "installation_token", failure: "status", status: 403 }))
      .rejects.toMatchObject({ operation: "installation_token", retriable: true });
    await expect(cancel(502, { error: "github", operation: "installation_token", failure: "unreachable" }))
      .rejects.toMatchObject({ code: "request_failed", operation: "installation_token", retriable: true });
    await expect(cancel(502, { error: "github", operation: "create_comment", failure: "unreachable" }))
      .rejects.toMatchObject({ code: "request_failed", operation: "create_comment", retriable: true });
    await expect(cancel(502, { error: "github", operation: "create_comment", failure: "unreadable" }))
      .rejects.toMatchObject({ code: "invalid_response", operation: "create_comment", retriable: false });
    await expect(cancel(502, { error: "github", operation: "installation_token_granted_more", failure: "overbroad" }))
      .rejects.toMatchObject({ code: "invalid_response", retriable: false });
    await expect(cancel(500, { error: "internal" })).rejects.toMatchObject({ code: "request_failed", retriable: true });
    await expect(cancel(403, { message: "Forbidden" })).rejects.toMatchObject({ code: "request_failed", retriable: false });
  });

  it("reads an installation without Pull requests: write as lacking the permission, so the link goes in the check", async () => {
    serve(() => Response.json({ error: "github", operation: "installation_token", failure: "status", status: 422 }, { status: 502 }));
    const refused = await viaMinter((authority) => authority.postComment({ installationId: 7, repositoryId: 42, number: 3, line: "x" }).pipe(Effect.flip));
    expect(githubLacksPermission(refused)).toBe(true);
  });

});
