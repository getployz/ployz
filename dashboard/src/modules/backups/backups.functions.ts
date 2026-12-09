import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";
import { BackUpVolumeInput } from "./backups";
import { backUpNow, readBackups, readBucketTerms, readVolumeBackups, setBackupBucket } from "./backups.server";

const Text = Schema.String.check(Schema.isMaxLength(16_000));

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

export const readVolumeBackupsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(BackUpVolumeInput))
  .handler(({ context, data }) => runActor(context, readVolumeBackups(context.actor, data)));

export const readBucketTermsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, readBucketTerms(context.actor, data)));

export const setBackupBucketServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, approval: PasskeyApproval })))
  .handler(({ context, data }) => runActor(context, setBackupBucket(context.actor, data)));

export const backUpNowServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(BackUpVolumeInput))
  .handler(({ context, data }) => runActor(context, backUpNow(context.actor, data)));
