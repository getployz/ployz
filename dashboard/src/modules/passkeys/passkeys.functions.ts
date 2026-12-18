import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { askTrust, beginPasskeyRegistration, endBrowserSession, witnessBrowserSession, finishPasskeyRegistration, listPasskeys, ownPasskeys, readInstallKey, trustAsks, trustMemberPasskey } from "#/modules/passkeys/passkeys.server";
import { Effect } from "effect";
import { SignedJson } from "#/modules/volumes/volume-inputs";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";


const InOrganization = Schema.Struct({ organizationSlug: Schema.String });

export const listPasskeysServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(InOrganization))
  .handler(({ context, data }) => runActor(context, listPasskeys(context.actor, data.organizationSlug)));

/** The passkeys you filed, before any Organization's Servers say what they trust. */
export const ownPasskeysServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .handler(({ context }) => runActor(context, ownPasskeys(context.actor.userId).pipe(
    Effect.map((rows) => rows.map(({ code, account, createdAt }) => ({ code, account, createdAt: createdAt.toISOString() }))),
  )));

export const beginPasskeyServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .handler(({ context }) => runActor(context, beginPasskeyRegistration(context.actor)));

/** The browser's `navigator.credentials.create` answer as JSON text; the WebAuthn verifier checks all of it. */
export const finishPasskeyServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ response: Schema.String.check(Schema.isMaxLength(64_000)) })))
  .handler(({ context, data }) => runActor(context, finishPasskeyRegistration(context.actor, data.response)));

export const installKeyServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(InOrganization))
  .handler(({ context, data }) => runActor(context, readInstallKey(context.actor, data.organizationSlug)));

const PasskeyCode = Schema.String.check(Schema.isPattern(/^[a-z2-7]{10}$/));

export const askTrustServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String, code: PasskeyCode })))
  .handler(({ context, data }) => runActor(context, askTrust(context.actor, data.organizationSlug, data.code)));

export const trustAsksServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(InOrganization))
  .handler(({ context, data }) => runActor(context, trustAsks(context.actor, data.organizationSlug)));

export const trustMemberPasskeyServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String, userId: Schema.String, code: PasskeyCode, step: SignedJson })))
  .handler(({ context, data }) => runActor(context, trustMemberPasskey(context.actor, data)));

export const cloudNowServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .handler(() => Date.now());

export const endBrowserSessionServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String, end: SignedJson })))
  .handler(({ context, data }) => runActor(context, endBrowserSession(context.actor, data)));

export const witnessBrowserSessionServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({
    organizationSlug: Schema.String,
    signed: Schema.Struct({ kind: Schema.Literals(["rule", "commit", "bundle"]), statement: SignedJson }),
  })))
  .handler(({ context, data }) => runActor(context, witnessBrowserSession(context.actor, data)));
