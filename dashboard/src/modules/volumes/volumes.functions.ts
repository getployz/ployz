import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";
import {
  addMirror, confirmStart, readEnvironmentPlaces, recordStart, readFailoverChoices, readFailoverTerms, readSnapshots, readStartAnywayTerms, refreshMirror, removeMirror, retireOldCopy,
  runRestore, takeSnapshot,
} from "./volumes.server";
import { VolumeInput } from "#/modules/volume-run/volume-run";
import { EnvironmentInput, RunRestoreInput, SignedJson } from "./volume-inputs";

const ServerName = Schema.NonEmptyString.check(Schema.isMaxLength(63));
const OnServer = Schema.Struct({ ...VolumeInput.fields, server: ServerName });

export const readEnvironmentPlacesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(EnvironmentInput))
  .handler(({ context, data }) => runActor(context, readEnvironmentPlaces(context.actor, data)));

export const readSnapshotsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OnServer))
  .handler(({ context, data }) => runActor(context, readSnapshots(context.actor, data)));

export const addMirrorServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...VolumeInput.fields, to: ServerName })))
  .handler(({ context, data }) => runActor(context, addMirror(context.actor, data)));

export const refreshMirrorServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({
    ...VolumeInput.fields, writer: rustMachineIdSchema, to: rustMachineIdSchema, slot: Schema.String.check(Schema.isPattern(/^[0-9]{1,20}$/)),
  })))
  .handler(({ context, data }) => runActor(context, refreshMirror(context.actor, data)));

export const removeMirrorServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OnServer.fields, approval: SignedJson })))
  .handler(({ context, data }) => runActor(context, removeMirror(context.actor, data)));

export const takeSnapshotServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OnServer.fields, request: Schema.NonEmptyString.check(Schema.isMaxLength(64)) })))
  .handler(({ context, data }) => runActor(context, takeSnapshot(context.actor, data)));

export const runRestoreServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(RunRestoreInput))
  .handler(({ context, data }) => runActor(context, runRestore(context.actor, data)));

export const readFailoverChoicesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(VolumeInput))
  .handler(({ context, data }) => runActor(context, readFailoverChoices(context.actor, data)));

export const retireOldCopyServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, approval: SignedJson })))
  .handler(({ context, data }) => runActor(context, retireOldCopy(context.actor, data)));

const Json = Schema.String.check(Schema.isMaxLength(64_000));

export const readFailoverTermsServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...VolumeInput.fields, service: Schema.NonEmptyString.check(Schema.isMaxLength(63)), choice: Json, staged: Json })))
  .handler(({ context, data }) => runActor(context, readFailoverTerms(context.actor, data)));

export const readStartAnywayTermsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...VolumeInput.fields, server: rustMachineIdSchema })))
  .handler(({ context, data }) => runActor(context, readStartAnywayTerms(context.actor, data)));

export const confirmStartServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, approval: SignedJson })))
  .handler(({ context, data }) => runActor(context, confirmStart(context.actor, data)));

export const recordStartServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...EnvironmentInput.fields, approval: SignedJson, failover: Schema.Boolean })))
  .handler(({ context, data }) => runActor(context, recordStart(context.actor, data)));
