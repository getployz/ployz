import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";
import {
  addMirror, readEnvironmentPlaces, readSnapshots, removeMirror, retireOldCopy, runRestore, takeSnapshot,
} from "./volumes.server";
import { EnvironmentInput, RunRestoreInput, SignedJson } from "./volume-inputs";

const ServerName = Schema.NonEmptyString.check(Schema.isMaxLength(63));
const VolumeInput = Schema.Struct({ ...EnvironmentInput.fields, volumeId: Schema.NonEmptyString });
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

export const retireOldCopyServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, approval: SignedJson })))
  .handler(({ context, data }) => runActor(context, retireOldCopy(context.actor, data)));
