import { createServerFn } from "@tanstack/react-start";
import { InstallCodeInput, MintInstallCodeInput } from "#/modules/machines/add-server/install-code";
import { keepInstallCode, mintInstallCode, readInstallCodeProgress } from "#/modules/machines/add-server/install-code.server";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";

export const mintInstallCodeServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(MintInstallCodeInput))
  .handler(({ context, data }) => runActor(context, mintInstallCode(context.actor, data)));

export const keepInstallCodeServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(InstallCodeInput))
  .handler(({ context, data }) => runActor(context, keepInstallCode(context.actor, data)));

export const installCodeProgressServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(InstallCodeInput))
  .handler(({ context, data }) => runActor(context, readInstallCodeProgress(context.actor, data)));
