import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";
import { changeBackups, readBackups, readBackupTerms, setBackupBucket } from "./backups.server";

const Text = Schema.String.check(Schema.isMaxLength(32_000));

const PasskeyApproval = Schema.Struct({
  passkey: Schema.Struct({
    body: Text,
    assertion: Schema.Struct({ credential_id: Text, authenticator_data: Text, client_data_json: Text, signature: Text }),
  }),
});

export const readBackupsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, readBackups(context.actor, data)));

export const readBackupTermsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, readBackupTerms(context.actor, data)));

export const setBackupBucketServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, approval: PasskeyApproval })))
  .handler(({ context, data }) => runActor(context, setBackupBucket(context.actor, data)));

export const changeBackupsServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, approval: PasskeyApproval })))
  .handler(({ context, data }) => runActor(context, changeBackups(context.actor, data)));
