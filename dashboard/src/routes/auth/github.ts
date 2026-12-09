import { createFileRoute } from "@tanstack/react-router";
import { Data, Effect } from "effect";
import { claimSignInCookie } from "#/modules/sandbox/claim-sign-in.server";
import { seeOther } from "#/server/api-route";
import { Auth } from "#/modules/identity/auth.server";
import { runAppEffect } from "#/server/run.server";

// Sign in and Deploy on the marketing site link here: one click from the page to GitHub's consent screen.
export const Route = createFileRoute("/auth/github")({
  server: {
    handlers: {
      GET: async ({ request }) => handleGithubSignIn(request),
    },
  },
});

const SIGN_IN_FAILED = "/auth?error=github_unavailable";
const STATE_MISMATCH = "state_mismatch";

class GithubSignInRefused extends Data.TaggedError("GithubSignInRefused")<{
  readonly status: number;
}> {}

const githubSignIn = Effect.fn("Auth.githubSignIn")(function* (request: Request) {
  const url = new URL(request.url);
  const failed = url.searchParams.get("error");
  if (failed !== null && failed !== STATE_MISMATCH) return seeOther(`/auth?${new URLSearchParams({ error: failed })}`);
  const callbackURL = safeCallbackURL(url);
  const session = yield* Effect.flatMap(Auth, (auth) => auth.getSession(request.headers));
  if (session !== null && session.user.isAnonymous !== true) return seeOther(callbackURL);

  // A first attempt whose state cookie went missing comes back here once (better-auth appends `error`), and a retry's
  // failure falls through to the sign-in page.
  const retryURL = failed === null ? `/auth/github?${new URLSearchParams({ callbackURL })}` : undefined;
  // better-auth's OAuth state cookie reaches the browser through tanstackStartCookies, not this response.
  const response = yield* Effect.flatMap(Auth, (auth) => auth.signInGithub(request.headers, callbackURL, retryURL));
  const location = response.headers.get("location");
  if (!response.ok || location === null) return yield* new GithubSignInRefused({ status: response.status });
  const redirect = seeOther(location);
  // Only the claim page's own button marks the sign-in, so a link from another site cannot claim for the visitor.
  const claim = request.headers.get("sec-fetch-site") === "same-origin"
    ? claimSignInCookie(callbackURL, new Date(), url.protocol === "https:")
    : null;
  if (claim !== null) redirect.headers.append("set-cookie", claim);
  return redirect;
});

export async function handleGithubSignIn(request: Request) {
  // A browser's speculative fetch of this link would mint a second state and overwrite the clicked one's cookie.
  if (isPrefetch(request)) return new Response(null, { status: 503, headers: { "cache-control": "no-store" } });
  return runAppEffect(
    githubSignIn(request).pipe(
      Effect.catchCause((cause) =>
        Effect.logError("GitHub sign-in did not start.", cause).pipe(Effect.as(seeOther(SIGN_IN_FAILED))),
      ),
    ),
    { signal: request.signal },
  );
}

// Browsers parse Location the way URL does: `/\evil.com` and `/<tab>/evil.com` start with one slash and still leave.
function safeCallbackURL(url: URL) {
  const value = url.searchParams.get("callbackURL");
  return value?.startsWith("/") && URL.parse(value, url)?.origin === url.origin ? value : "/cloud";
}

const isPrefetch = (request: Request) =>
  [request.headers.get("sec-purpose"), request.headers.get("purpose")].some((purpose) => purpose?.includes("prefetch") === true);
