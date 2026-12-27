/**
 * Save a registry login from this browser. It is sealed here to the key the Servers proved they hold, then handed to
 * one of them over this browser's own connection, so Cloud sees neither the token nor what it was sealed into.
 */
import { Option, Schema } from "effect";
import { type Fleet, within } from "#/modules/live-cluster/live-cluster";
import { maySaveLoginServerFn } from "./registry-logins.functions";

export type LoginInput = {
  readonly registry: string;
  readonly username: string;
  readonly token: string;
  /** The person says that the registry and its sign-in don't run on Ployz. */
  readonly notOnPloyz: boolean;
};

/** `host` isn't a registry known to run outside Ployz, so the person has to say that it does. */
export class RegistryUnknown extends Error {
  constructor(readonly host: string) {
    super(`Say where ${host} runs.`);
  }
}

/** The host `registry` names when it isn't known to run outside Ployz, or null. Throws for what names no registry. */
export async function unknownRegistry(registry: string): Promise<string | null> {
  const { registryHost } = await import("@ployz/sdk/authority");
  const { host, hosted } = registryHost(registry);
  return hosted ? null : host;
}

/** A Server tries the registry's name and asks Docker before it saves. */
const SAVE_MS = 20_000;

/** Why a Server refused, and the Servers it says are in the way. */
const Refusal = Schema.Struct({
  code: Schema.String,
  message: Schema.String,
  details: Schema.optional(Schema.Unknown),
});
const NamesServers = Schema.Struct({ servers: Schema.NonEmptyArray(Schema.String) });

function refusedBy(server: string, { code, message, details }: typeof Refusal.Type): Error {
  const named = Option.getOrNull(Schema.decodeUnknownOption(NamesServers)(details))?.servers.join(", ");
  if (code === "unsupported") return new Error(`Upgrade ${named ?? server} first, then save again.`);
  if (code === "unavailable" && named !== undefined) return new Error(`${named} didn't answer. Start or remove it, then save again.`);
  return new Error(message);
}

/** Answers the host the login is kept under. A Server may be too old to know a registry this page does, and then asks too. */
export async function saveLogin(organizationSlug: string, fleet: Fleet, input: LoginInput): Promise<string> {
  const { registryHost, sealLogin } = await import("@ployz/sdk/authority");
  const { host, hosted } = registryHost(input.registry);
  if (!hosted && !input.notOnPloyz) throw new RegistryUnknown(host);
  await maySaveLoginServerFn({ data: { organizationSlug } });
  const [server] = fleet.reached;
  if (server === undefined || fleet.cluster === null) throw new Error("Your servers didn't answer. Try again.");
  const login = sealLogin(fleet.cluster, host, { username: input.username.trim(), password: input.token.trim() });
  try {
    await within(server.machine.call("set_registry_login", { change: { save: login }, not_on_ployz: input.notOnPloyz }), SAVE_MS);
  } catch (error) {
    const refusal = Option.getOrNull(Schema.decodeUnknownOption(Refusal)(error));
    if (refusal === null) throw new Error(`${server.name} didn't answer. Try again.`);
    if (refusal.code === "confirmation_required") throw new RegistryUnknown(host);
    throw refusedBy(server.name, refusal);
  }
  return host;
}
