import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { refusalFor } from "#/modules/organization/permissions";
import { ServerLacks } from "#/modules/runtime/daemon-compat";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { refusalWords } from "#/modules/runtime/ployz.server";
import { Forbidden, Unavailable, Validation } from "#/server/public-error";

type Org = { readonly organizationSlug: string };

const unanswered = () => new Unavailable({ message: "Your servers didn't answer. Try again.", userFacing: true });

/** The registries the Servers hold a login for, by host: none while the one asked is too old to read a login, as none can be saved then. */
export const readRegistryLogins = Effect.fn("RegistryLogins.read")(function* (actor: Actor, input: Org) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  const opened = yield* (yield* OrganizationRuntime).open(organization.id);
  if (opened.status === "no_connection") return [];
  if (opened.status === "unreachable") return yield* unanswered();
  return yield* opened.connected.registryLogins().pipe(
    Effect.catch((error) => error instanceof ServerLacks ? Effect.succeed<readonly string[]>([]) : Effect.fail(unanswered())),
  );
}, Effect.scoped);

/** Refuse anyone who may not operate Servers. Support reads which logins there are and never changes them. */
export const requireLoginEditor = Effect.fn("RegistryLogins.requireEditor")(function* (actor: Actor, input: Org) {
  const access = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  if (access.kind === "support") return yield* new Forbidden({ message: refusalFor("servers:operate"), userFacing: true });
  return access.organization;
});

export const removeRegistryLogin = Effect.fn("RegistryLogins.remove")(function* (actor: Actor, input: Org & { readonly host: string }) {
  const organization = yield* requireLoginEditor(actor, input);
  const opened = yield* (yield* OrganizationRuntime).open(organization.id);
  if (opened.status !== "connected") return yield* unanswered();
  yield* opened.connected.removeRegistryLogin(input.host).pipe(
    Effect.mapError((error) => new Validation({ message: refusalWords(error), userFacing: true })),
  );
}, Effect.scoped);
