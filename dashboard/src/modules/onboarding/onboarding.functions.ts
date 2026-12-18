import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { imageHttpPort } from "#/modules/onboarding/image-port.server";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";

export const imageHttpPortServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ image: Schema.NonEmptyString.check(Schema.isMaxLength(500)) })))
  .handler(({ context, data }) => runActor(context, imageHttpPort(data.image)));
