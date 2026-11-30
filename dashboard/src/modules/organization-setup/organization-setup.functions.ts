import { createServerFn } from "@tanstack/react-start";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";
import { ChooseTrafficInput, FinishSetupInput } from "./organization-setup";
import { chooseTraffic, finishSetup } from "./organization-setup.server";

export const chooseTrafficServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(ChooseTrafficInput))
  .handler(({ context, data }) => runActor(context, chooseTraffic(context.actor, data.organizationSlug, data.plan)));

export const finishSetupServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(FinishSetupInput))
  .handler(({ context, data }) => runActor(context, finishSetup(context.actor, data.organizationSlug)));
