import { createServerFn } from "@tanstack/react-start";
import { Effect, Schema } from "effect";
import { resizeVolumeAs } from "#/modules/operations/operations.server";
import { Conflict } from "#/server/public-error";
import { authenticated, callerMiddleware, runActor, strictValidator } from "#/server/tanstack";
import {
  addMirror, readEnvironmentPlaces, readSnapshots, removeMirror, runRestore, takeSnapshot,
} from "./volumes.server";
import { AddMirrorInput, EnvironmentInput, OnServer, ResizeVolumeInput, RunRestoreInput, SignedJson } from "./volume-inputs";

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
  .validator(strictValidator(AddMirrorInput))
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

export const resizeVolumeServerFn = createServerFn({ method: "POST" })
  .middleware([callerMiddleware(ResizeVolumeInput)])
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const resized = yield* resizeVolumeAs(context.caller, data);
    if (!resized.ok) return yield* new Conflict({ message: resized.refusal.message, userFacing: true });
    return resized.held;
  })));
