import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";
import { addMirror, readEnvironmentPlaces, readFailoverChoices, readSnapshots, removeMirror, retireOldCopy, runRestore, takeSnapshot } from "./volumes.server";

const Environment = Schema.Struct({ project: Schema.NullOr(Schema.String), environment: Schema.NullOr(Schema.String) });
const ServerName = Schema.NonEmptyString.check(Schema.isMaxLength(63));
const EnvironmentInput = Schema.Struct({ ...OrganizationSlugInput.fields, environment: Environment });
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

/** The passkey-answered approval travels as JSON text; the Server parses and checks all of it before it acts. */
export const removeMirrorServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OnServer.fields, approval: Schema.String.check(Schema.isMaxLength(64_000)) })))
  .handler(({ context, data }) => runActor(context, removeMirror(context.actor, data)));

export const takeSnapshotServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OnServer.fields, request: Schema.NonEmptyString.check(Schema.isMaxLength(64)) })))
  .handler(({ context, data }) => runActor(context, takeSnapshot(context.actor, data)));

const DockerName = Schema.NonEmptyString.check(Schema.isMaxLength(255));

/** The passkey-answered Restore step travels as JSON text; the Server parses and checks all of it before it copies. */
export const runRestoreServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({
    ...EnvironmentInput.fields,
    server: rustMachineIdSchema,
    seed: Schema.Struct({ name: DockerName, into: DockerName, guid: Schema.NonEmptyString.check(Schema.isMaxLength(64)) }),
    approval: Schema.String.check(Schema.isMaxLength(64_000)),
  })))
  .handler(({ context, data }) => runActor(context, runRestore(context.actor, data)));

export const readFailoverChoicesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(VolumeInput))
  .handler(({ context, data }) => runActor(context, readFailoverChoices(context.actor, data)));

/** The passkey-answered Retire step travels as JSON text; the Server it names parses and checks all of it before it stops anything. */
export const retireOldCopyServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, approval: Schema.String.check(Schema.isMaxLength(64_000)) })))
  .handler(({ context, data }) => runActor(context, retireOldCopy(context.actor, data)));
