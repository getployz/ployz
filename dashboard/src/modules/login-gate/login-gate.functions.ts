import { setResponseHeader } from "@tanstack/react-start/server";
import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";
import { findLoginDomain } from "./login-gate.server";

export const findLoginDomainServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ hostname: Schema.NonEmptyString })))
  .handler(async ({ context, data }) => {
    setResponseHeader("cache-control", "private, no-store");
    return await runActor(context, findLoginDomain(context.actor, data.hostname));
  });
