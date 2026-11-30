import { Effect, Option, Schema } from "effect";
import { Auth } from "#/modules/identity/auth.server";
import { StoreRefused } from "#/lib/refusal";
import { completeGithubConnect, startGithubConnect } from "#/modules/github/github-connect.server";
import { Forbidden, NotFound, Unauthorized } from "#/server/public-error";
import { htmlPage, seeOther } from "#/server/api-route";

const escape = (text: string) => text.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

function refusal(status: number, message: string, link = { href: "/cloud", label: "Back to Ployz" }) {
  return htmlPage(
    status,
    `<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>GitHub not connected</title>`
      + `<body style="font:15px system-ui,sans-serif;max-width:28rem;margin:20vh auto;padding:0 1.5rem;color:#111">`
      + `<h1 style="font-size:18px;font-weight:600">GitHub not connected</h1><p style="color:#555">${escape(message)}</p>`
      + `<p><a href="${escape(link.href)}" style="color:#111">${escape(link.label)}</a></p></body>`,
  );
}

const signedIn = Effect.fn("GithubConnect.signedIn")(function* (request: Request) {
  const session = yield* (yield* Auth).getSession(request.headers);
  if (session === null) return yield* new Unauthorized();
  return { userId: session.user.id };
});

const ClaimDetails = Schema.Struct({ claim_url: Schema.String });

const claimLink = (error: StoreRefused) => Schema.decodeUnknownOption(ClaimDetails)(error.details).pipe(
  Option.map(({ claim_url }) => ({ href: claim_url, label: "Claim this Organization" })),
  Option.getOrUndefined,
);

const answer = <R>(effect: Effect.Effect<string, unknown, R>) => effect.pipe(
  Effect.map(seeOther),
  Effect.catchIf(
    (error) => error instanceof Unauthorized || error instanceof Forbidden || error instanceof NotFound || error instanceof StoreRefused,
    (error) => Effect.succeed(error instanceof Unauthorized ? seeOther("/auth")
      : error instanceof StoreRefused ? refusal(403, error.message, claimLink(error))
      : error instanceof Forbidden ? refusal(403, error.message) : refusal(404, "No such Organization.")),
  ),
  Effect.catchCause((cause) =>
    Effect.logError("GitHub connect failed.", cause).pipe(Effect.as(refusal(500, "Something went wrong. Try again."))),
  ),
);

export const githubConnectResponse = (request: Request) => {
  const params = new URL(request.url).searchParams;
  return answer(Effect.gen(function* () {
    const actor = yield* signedIn(request);
    const returnTo = params.get("return") === "setup" ? "setup" : "settings";
    return yield* startGithubConnect(actor, params.get("organization") ?? "", params.get("existing") === "1", returnTo);
  }));
};

export const githubCallbackResponse = (request: Request) => {
  const params = new URL(request.url).searchParams;
  return answer(Effect.gen(function* () {
    return yield* completeGithubConnect(yield* signedIn(request), params);
  }));
};
