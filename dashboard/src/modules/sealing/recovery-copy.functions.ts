import { setResponseHeader } from "@tanstack/react-start/server";
import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";
import { readKeyHolders, readPasskeyCopySetup, readRecovery, recoverWithPasskey, wrapPasskeyCopy } from "./recovery-copy.server";

const Base64Url = Schema.String.check(Schema.isPattern(/^[A-Za-z0-9_-]{1,4096}$/));
const Assertion = Schema.Struct({
  credential_id: Base64Url,
  authenticator_data: Base64Url,
  client_data_json: Base64Url,
  signature: Base64Url,
});
const Statement = {
  organizationSlug: Schema.NonEmptyString,
  body: Schema.String.check(Schema.isMaxLength(4096)),
  assertion: Assertion,
};

export const readPasskeyCopySetupFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => {
    setResponseHeader("cache-control", "private, no-store");
    return runActor(context, readPasskeyCopySetup(context.actor, data.organizationSlug));
  });

export const readKeyHoldersFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => {
    setResponseHeader("cache-control", "private, no-store");
    return runActor(context, readKeyHolders(context.actor, data.organizationSlug));
  });

export const wrapPasskeyCopyFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct(Statement)))
  .handler(({ context, data }) => runActor(context, wrapPasskeyCopy(context.actor, data)));

export const readRecoveryFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => {
    setResponseHeader("cache-control", "private, no-store");
    return runActor(context, readRecovery(context.actor, data.organizationSlug));
  });

export const recoverWithPasskeyFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...Statement, sealed: Schema.String.check(Schema.isPattern(/^[A-Za-z0-9+/]{107}=$/)) })))
  .handler(({ context, data }) => runActor(context, recoverWithPasskey(context.actor, data)));
