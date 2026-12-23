import type { ContainerObservation, KeyMember, MachineObservation } from "@ployz/sdk";
import { managementCapability, sealClusterProof } from "@ployz/sdk/authority";
import { connect, type Machine } from "@ployz/sdk/browser";
import { toBase64 } from "./bytes.ts";
import { Refusal } from "./refusal.ts";
import type { Home } from "./request.ts";
import { SETTINGS } from "./settings.ts";
import { plain } from "./text.ts";

const ANSWER_MS = 12_000;

export type Server = { readonly name: string; readonly member: KeyMember; readonly machine: Machine | null };

/** Servers that don't take this page's reading key: it ran out, someone removed it, or it never reached them. */
export class ReaderRefused extends Error {
  constructor(
    /** Their names, when a Server that took it lists them. */
    readonly names: readonly string[] = [],
    /** Every Server to ask, as one that proved the Cluster's key lists them. Null when none did. */
    readonly members: readonly KeyMember[] | null = null,
  ) {
    super("A Server doesn't take this page's reading key.");
  }
}

const within = <Answer>(work: Promise<Answer>): Promise<Answer> =>
  Promise.race([work, new Promise<never>((_, reject) => setTimeout(() => reject(new Error("It didn't answer.")), ANSWER_MS))]);

// SAFETY: a Server answers each command with the payload its RPC catalog names, and callers name that type.
const ask = async <Answer>(machine: Machine, command: string, payload: Readonly<Record<string, string>> = {}) =>
  await within(machine.call(command, payload)) as Answer;

const refusedKey = (error: unknown) => error instanceof Error && "code" in error && error.code === "unauthenticated";
const reason = (error: unknown) => error instanceof Error ? error.message : "It didn't answer.";

/** A connection to the Server at `identity`, once it has opened a nonce sealed to `cluster`, which only a member can. */
async function open(identity: string, cluster: string, secret: Uint8Array): Promise<Machine> {
  const machine = await within(connect({ capability: managementCapability(identity, secret), relay: SETTINGS.relay }));
  try {
    const nonce = crypto.getRandomValues(new Uint8Array(32));
    const { nonce: opened } = await ask<{ nonce: string }>(machine, "prove_cluster", { proof: sealClusterProof(cluster, secret, nonce) });
    if (opened !== toBase64(nonce)) throw new Error("It isn't part of this Cluster.");
    return machine;
  } catch (error) {
    await machine.close();
    throw error;
  }
}

/** A Server's address as it reports it, which the generated type leaves out. */
const identityOf = ({ machine: { runtime } }: MachineObservation) => (runtime as { management_identity?: string | null }).management_identity ?? null;

/**
 * Every Server of `home`'s Cluster, as one that proved the Cluster's key lists them. Each is dialled and proved in turn.
 * The addresses Cloud gave only say where to knock first.
 *
 * @throws {ReaderRefused} when any Server answers that it doesn't take this page's reading key. It isn't silent, and the
 *   person can let this page read it.
 * @throws {Refusal} when none proves it's in the Cluster.
 */
export async function openServers(home: Home, secret: Uint8Array): Promise<Server[]> {
  const knocks = await Promise.allSettled(home.servers.map(async ({ identity }) => ({ identity, machine: await open(identity, home.cluster, secret) })));
  const opened = knocks.flatMap((knock) => knock.status === "fulfilled" ? [knock.value] : []);
  const [entry] = opened;
  if (entry === undefined) {
    if (knocks.some((knock) => knock.status === "rejected" && refusedKey(knock.reason))) throw new ReaderRefused();
    throw new Refusal("None of your Servers answered", knocks.map((knock, at) =>
      `The one Ployz Cloud calls “${plain(home.servers[at]?.name ?? "")}”: ${plain(knock.status === "rejected" ? reason(knock.reason) : "")}`),
    "Check that your Servers are online and up to date, then open this request again.");
  }
  const { machines } = await ask<{ machines: MachineObservation[] }>(entry.machine, "list_machines");
  const closed: string[] = [];
  const servers = await Promise.all(machines.map(async (observation): Promise<Server> => {
    const { id, name, public_key } = observation.machine;
    const member = { id, public_key };
    const identity = identityOf(observation);
    const held = opened.find((server) => server.identity === identity)?.machine;
    if (held !== undefined) return { name: plain(name), member, machine: held };
    try {
      if (identity === null) throw new Error("It doesn't say how to reach it.");
      return { name: plain(name), member, machine: await open(identity, home.cluster, secret) };
    } catch (error) {
      if (refusedKey(error)) closed.push(plain(name));
      return { name: plain(name), member, machine: null };
    }
  }));
  const listed = new Set(servers.map((server) => server.machine));
  await Promise.all(opened.filter(({ machine }) => !listed.has(machine)).map(({ machine }) => machine.close()));
  if (closed.length > 0) {
    await closeServers(servers);
    throw new ReaderRefused(closed, servers.map(({ member }) => member));
  }
  return servers;
}

export const closeServers = (servers: readonly Server[]) => Promise.allSettled(servers.map((server) => server.machine?.close()));

/** What a Cluster runs, as its own Servers say. */
export type Live = {
  /** Every Container of every Environment. */
  readonly containers: readonly ContainerObservation[];
  readonly servers: ReadonlyArray<{ readonly id: string; readonly name: string }>;
  readonly answered: readonly string[];
  /** The Servers that didn't say what they run. */
  readonly silent: readonly string[];
};

export async function readLive(servers: readonly Server[]): Promise<Live> {
  const answers = await Promise.all(servers.map(async ({ name, machine }) => {
    if (machine === null) return { name, copies: null };
    try {
      const { containers } = await ask<{ containers: ContainerObservation[] }>(machine, "list_containers", { environment: "included" });
      return { name, copies: containers };
    } catch {
      return { name, copies: null };
    }
  }));
  return {
    containers: answers.flatMap(({ copies }) => copies ?? []),
    servers: servers.map(({ name, member }) => ({ id: member.id, name })),
    answered: answers.filter(({ copies }) => copies !== null).map(({ name }) => name),
    silent: answers.filter(({ copies }) => copies === null).map(({ name }) => name),
  };
}
