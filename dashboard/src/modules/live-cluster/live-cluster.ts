/**
 * This browser's own view of the Servers: a key it makes for one visit, which the person's passkey asks each Server to
 * trust, and a direct connection to each Server through the relay. Every spec, copy and Volume the dashboard shows,
 * and every spec a passkey signs, is read here, never from Cloud. Cloud only names where the Servers are.
 *
 * ```text
 *   passkey ─▶ Key step ─▶ Cloud relays it ─▶ each Server trusts this visit's key
 *   browser ── relay ──▶ Server A ── list_machines names B, C …
 *   browser ── relay ──▶ Server B, C …
 * ```
 */
import type {
  ClusterProven, ContainerObservation, DockerVolume, KeyMember, MachineDetails, MachineObservation, PatchLastRan, Place, ResolvedServiceSpec, Signed,
} from "@ployz/sdk";
import type { Machine } from "@ployz/sdk/browser";
import { Option, Schema } from "effect";
import { toErrorMessage } from "#/lib/error-message";
import { approve } from "#/modules/passkeys/passkey-approval";

/** How long a passkey's approval of this visit's key stays open, and how long the key itself lives. */
const APPROVAL_WINDOW_MS = 10 * 60_000;
export const VISIT_MS = 15 * 60_000;

/** How long one Server may take to answer before the read goes on without it. */
export const ANSWER_MS = 10_000;

/** How long Servers that answer close together are gathered, so the page changes once for them all. */
const GATHER_MS = 100;

/** How long a Server that connected may take to list the others before the next one that connected is asked too. */
const NEXT_ENTRY_MS = 1_000;

/** This visit's key: random bytes that live only in this page's memory, never in any storage. */
let visitSecret: Uint8Array<ArrayBuffer> | null = null;

const secret = () => (visitSecret ??= crypto.getRandomValues(new Uint8Array(32)));

export type Terms = {
  readonly cluster: string;
  readonly members: ReadonlyArray<KeyMember>;
  readonly servers: ReadonlyArray<{ readonly id: string; readonly name: string; readonly identity: string }>;
};

/**
 * The person's passkey approves this visit's key on each Member, for {@link VISIT_MS} at the Operator scope: it connects
 * and drives deploys a passkey signs, and never execs, tunnels or opens a secret. Returns the signed step for Cloud to
 * relay, and when the key stops working.
 */
export async function approveVisit(terms: Terms): Promise<{ readonly step: Signed; readonly until: number }> {
  const { browserKey, passkeyBrowserStep } = await import("@ployz/sdk/authority");
  const now = Date.now();
  const draft = passkeyBrowserStep({
    cluster: terms.cluster,
    key: browserKey(secret()),
    scope: "operator",
    key_expires_at: now + VISIT_MS,
    members: terms.members,
    operation: crypto.randomUUID().replaceAll("-", ""),
    issued_at: now,
    expires_at: now + APPROVAL_WINDOW_MS,
  });
  const step = await approve({
    purpose: "workflow",
    answer: async (sign) => ({ body: draft.step, signatures: [], proposal: await sign(draft.bundle) }),
  });
  return { step, until: now + VISIT_MS };
}

/** A Machine RPC's answer, typed as the Machine's RPC catalog names it for `command`. */
export async function ask<Answer>(machine: Pick<Machine, "call">, command: string, payload: Readonly<Record<string, string>>): Promise<Answer> {
  // SAFETY: the daemon answers each command with the payload its catalog entry names; callers name that type.
  return (await machine.call(command, payload)) as Answer;
}

export const within = <T,>(work: Promise<T>, ms: number) =>
  Promise.race([work, new Promise<never>((_, reject) => setTimeout(() => reject(new Error("The Server didn't answer in time.")), ms))]);

/** The field the generated type skips: a Server's Management Identity as 64 hex digits, which `ployz` dials it by. */
const Dialable = Schema.Struct({ management_identity: Schema.String.check(Schema.isPattern(/^[0-9a-f]{64}$/u)) });

const identityOf = (observation: MachineObservation): string | null =>
  Option.getOrNull(Option.map(Schema.decodeUnknownOption(Dialable)(observation.machine.runtime), (runtime) => runtime.management_identity));

export type ServerLink = {
  readonly id: string;
  readonly name: string;
  /** Its region as the Servers list it, or null for one Cloud named that no Server listed. */
  readonly region: string | null;
  readonly machine: Machine | null;
  /** Why it isn't reached, or null when it is or its dial still runs. */
  readonly problem: string | null;
};

/** The region a Server's `region` Label puts it in: `default` with none, or with one that is no region, as `Region::labelled` reads it. */
function regionOf(observation: MachineObservation, parseRegion: (value: string) => string): string {
  const label = observation.machine.labels["region"];
  if (label === undefined) return "default";
  try {
    return parseRegion(label);
  } catch {
    return "default";
  }
}

/** The Servers this browser reached so far, each by its own connection, and the Sealing key they hold. */
export class Fleet {
  constructor(
    readonly servers: ReadonlyArray<ServerLink>,
    readonly cluster: string | null,
    /** Whether every dial has ended. Until then a Server may still join or be dropped, so nothing is sealed or signed. */
    readonly settled = true,
    /** Names the visit: every Fleet one visit shows shares it. */
    readonly visit: string = crypto.randomUUID(),
  ) {}

  get reached() {
    return this.servers.filter((server): server is ServerLink & { machine: Machine } => server.machine !== null);
  }

  get complete() {
    return this.servers.every((server) => server.machine !== null);
  }
}

/** Connect to the Server `identity` names, with this visit's key. */
async function dial(identity: string): Promise<Machine> {
  const [{ connect }, { managementCapability }] = await Promise.all([import("@ployz/sdk/browser"), import("@ployz/sdk/authority")]);
  return connect({ capability: managementCapability(identity, secret()) });
}

/** The connection `connecting` opens. One that opens after its {@link ANSWER_MS} is closed. */
async function inTime(connecting: Promise<Machine>): Promise<Machine> {
  try {
    return await within(connecting, ANSWER_MS);
  } catch (error) {
    connecting.then((machine) => machine.close()).catch(() => {});
    throw error;
  }
}

const problemOf = <E,>(error: E) => toErrorMessage(error, "It didn't answer.");

const sealingKey = (details: MachineDetails) =>
  details.sealing?.kind === "held" || details.sealing?.kind === "awaits_recovery" ? details.sealing.public_key : null;

const listMachines = async (machine: Machine) =>
  (await within(ask<{ machines: MachineObservation[] }>(machine, "list_machines", {}), ANSWER_MS)).machines;

/**
 * Dial every Server Cloud names at once, take the list of the first that gives one, and dial every Server on it by the
 * Management Identity listed there: the Servers, not Cloud, say which Servers there are and how to reach them. `show`
 * gets the Fleet as Servers prove themselves; the returned one is final.
 *
 * Being fast never decides the final Fleet. Its list is that of the first Server in Cloud's order that answered, and a
 * Server missing from it is dropped, as is a connection Cloud named under another identity. Two Servers that report
 * different Sealing keys refuse the whole Fleet, however late the second one answers. Aborting `left` closes every
 * connection, those still opening included.
 */
export async function openFleet(
  terms: Terms,
  show: (fleet: Fleet) => void,
  left: AbortSignal,
  net: { readonly dial: (identity: string) => Promise<Machine>; readonly proves: typeof proves } = { dial, proves },
): Promise<Fleet> {
  const visit = crypto.randomUUID();
  const config = import("@ployz/sdk/config");
  const open = new Set<Machine>();
  const dials = new Map<string, Promise<Machine>>();
  const links = new Map<string, ServerLink>();
  const joining: Array<Promise<void>> = [];
  let cluster: string | null = null;
  /** Once true, a connection that still opens is closed and nothing more is shown. */
  let ended = false;
  let gathering: ReturnType<typeof setTimeout> | undefined;

  const drop = (machine: Machine) => {
    if (open.delete(machine)) void machine.close().catch(() => {});
  };
  const end = () => {
    ended = true;
    clearTimeout(gathering);
    open.forEach(drop);
  };
  if (left.aborted) end();
  left.addEventListener("abort", end, { once: true });

  /** The one connection to `identity`, whoever named it. */
  const reach = (identity: string) => {
    const dialed = dials.get(identity) ?? inTime(net.dial(identity)).then((machine) => {
      open.add(machine);
      if (ended) drop(machine);
      return machine;
    });
    dials.set(identity, dialed);
    return dialed;
  };

  let disagree = () => {};
  const disagreed = new Promise<null>((resolve) => { disagree = () => resolve(null); });
  /** Why the Server at `identity` can't be read, or its connection once it opened a nonce sealed to the Cluster's key. */
  const join = async (identity: string): Promise<Pick<ServerLink, "machine" | "problem">> => {
    try {
      const machine = await reach(identity);
      const key = sealingKey(await within(ask<MachineDetails>(machine, "inspect", {}), ANSWER_MS));
      if (key !== null && key !== (cluster ??= key)) disagree();
      // Reporting the key, which is public, proves nothing.
      const problem = key === null ? "It doesn't hold your cluster's key." : await net.proves(machine, key);
      if (problem === null) return { machine, problem };
      drop(machine);
      return { machine: null, problem };
    } catch (error) {
      return { machine: null, problem: problemOf(error) };
    }
  };
  const settle = (link: ServerLink) => {
    links.set(link.id, link);
    if (ended) return;
    gathering ??= setTimeout(() => {
      gathering = undefined;
      const fleet = new Fleet([...links.values()], cluster, false, visit);
      if (fleet.reached.length > 0) show(fleet);
    }, GATHER_MS);
  };

  let connected = 0;
  let listed = false;
  const asked = terms.servers.map(async ({ identity }) => {
    const machine = await reach(identity);
    await new Promise((resolve) => setTimeout(resolve, connected++ * NEXT_ENTRY_MS));
    if (listed) throw new Error("Not asked.");
    const machines = await listMachines(machine);
    listed = true;
    return { identity, machines };
  });
  let entry: Awaited<(typeof asked)[number]>;
  try {
    entry = await Promise.any(asked);
  } catch {
    const outcomes = await Promise.allSettled(asked);
    end();
    return new Fleet(terms.servers.map(({ id, name }, index) => {
      const outcome = outcomes[index];
      return { id, name, region: null, machine: null, problem: outcome?.status === "rejected" ? problemOf(outcome.reason) : "Not reached." };
    }), null, true, visit);
  }

  const { parseRegion } = await config;
  const admit = (machines: ReadonlyArray<MachineObservation>) => {
    for (const observation of machines) {
      const { id, name } = observation.machine;
      if (links.has(id)) continue;
      const link = { id, name, region: regionOf(observation, parseRegion), machine: null, problem: null };
      links.set(id, link);
      const identity = identityOf(observation);
      if (identity === null) settle({ ...link, problem: "It doesn't say how to reach it. Upgrade it." });
      else joining.push(join(identity).then((outcome) => settle({ ...link, ...outcome })));
    }
  };
  admit(entry.machines);

  const finish = async () => {
    let { machines } = entry;
    for (const { identity } of terms.servers) {
      if (identity === entry.identity) break;
      const first = await reach(identity).then(listMachines).catch(() => null);
      if (first === null) continue;
      machines = first;
      admit(first);
      break;
    }
    await Promise.all(joining);
    return machines;
  };
  const outcome = await Promise.race([finish(), disagreed]);
  if (outcome === null) {
    end();
    const problem = "Your servers don't agree on the cluster's key.";
    return new Fleet([...links.values()].map((link) => ({ ...link, machine: null, problem })), null, true, visit);
  }
  ended = true;
  clearTimeout(gathering);
  const servers = outcome.flatMap(({ machine }) => links.get(machine.id) ?? []);
  const kept = new Set(servers.map((server) => server.machine));
  open.forEach((machine) => { if (!kept.has(machine)) drop(machine); });
  return new Fleet(servers, cluster, true, visit);
}

const base64 = (bytes: Uint8Array) => btoa(String.fromCharCode(...bytes));

/** Why `machine` didn't prove it holds the Cluster's Sealing key `cluster`, or null when it did. */
export async function proves(machine: Pick<Machine, "call">, cluster: string): Promise<string | null> {
  const { sealClusterProof } = await import("@ployz/sdk/authority");
  const nonce = crypto.getRandomValues(new Uint8Array(32));
  try {
    const proof = sealClusterProof(cluster, secret(), nonce);
    const answer = await within(ask<ClusterProven>(machine, "prove_cluster", { proof }), ANSWER_MS);
    return answer.nonce === base64(nonce) ? null : "It didn't prove it holds your cluster's key.";
  } catch (error) {
    return `It didn't prove it holds your cluster's key: ${problemOf(error)}`;
  }
}

/** One Service as the Servers run it in a Namespace: its copies and the specs they run. */
export type LiveService = {
  readonly id: string;
  readonly name: string;
  readonly copies: ReadonlyArray<ContainerObservation>;
};

/** What the Servers that answered run in one Namespace, read by this browser. */
export type LiveNamespace = {
  readonly namespace: string;
  readonly services: ReadonlyArray<LiveService>;
  /** The specs a Patch lands on, Sealed values as ciphertext, as `ployz deploy` reads them. */
  readonly installed: ReadonlyArray<ResolvedServiceSpec>;
  /** The specs of copies that stopped while another copy of their Service runs: a review names whose secrets a change opens, and theirs still open. */
  readonly stopped: ReadonlyArray<ResolvedServiceSpec>;
  /** The specs of replaced copies that still run beside the newest version: a review counts them as running. */
  readonly replaced: ReadonlyArray<ResolvedServiceSpec>;
  readonly volumes: ReadonlyArray<DockerVolume>;
  /** Whether every Server answered: otherwise a Service seen nowhere may run on one that didn't. */
  readonly complete: boolean;
  /** What the Servers that didn't answer last ran, or null when the one asked can't tell. */
  readonly lastRan: PatchLastRan | null;
  /** The Servers this read is without, each with why, or null while it is still being dialed. */
  readonly unanswered: ReadonlyArray<{ readonly name: string; readonly problem: string | null }>;
};

const ACTIVE = new Set(["running", "paused", "restarting"]);

/** The spec of a Service's newest copies, when as many as it asks for are routed. */
function whole(running: ReadonlyArray<ContainerObservation>): string | undefined {
  const made = (copy: ContainerObservation) => copy.gen ?? 1;
  const latest = Math.max(...running.map(made));
  const newest = running.filter((copy) => made(copy) === latest);
  const [first] = newest;
  if (first === undefined) return undefined;
  const spec = JSON.stringify(first.resolved_spec);
  if (newest.some((copy) => JSON.stringify(copy.resolved_spec) !== spec)) return undefined;
  const routed = running.filter((copy) => copy.rotation === "in" && JSON.stringify(copy.resolved_spec) === spec);
  const { mode } = first.resolved_spec;
  const enough = mode.mode === "replicated"
    ? routed.length >= mode.replicas
    : running.every((copy) => copy.rotation === "out" || routed.some((other) => other.machine_id === copy.machine_id));
  return enough ? spec : undefined;
}

/**
 * The specs that say what each Service is now: the running copies', unless none runs, and the newest alone once it
 * serves whole. A Deploy keeps older copies beside it while a Server is off, and one that was off comes back with its
 * own. The same rule as `ployz_client::patch::read_live`.
 */
export function installedOf(copies: ReadonlyArray<ContainerObservation>): ResolvedServiceSpec[] {
  const byService = new Map<string, ContainerObservation[]>();
  for (const copy of copies) {
    if (copy.kind !== "service_container") continue;
    const id = copy.resolved_spec.service_id;
    byService.set(id, [...(byService.get(id) ?? []), copy]);
  }
  return [...byService.values()].flatMap((group) => {
    const running = group.filter((copy) => ACTIVE.has(copy.runtime.state));
    const newest = whole(running);
    return (running.length > 0 ? running : group)
      .sort(newestFirst)
      .map((copy) => copy.resolved_spec)
      .filter((spec) => newest === undefined || JSON.stringify(spec) === newest);
  });
}

/** Newest copy first, one out of routing after every routed one. */
const newestFirst = (left: ContainerObservation, right: ContainerObservation) =>
  Number(right.rotation === "in") - Number(left.rotation === "in")
  || (right.gen ?? 1) - (left.gen ?? 1)
  || right.created_at_unix_nanos - left.created_at_unix_nanos;

/** The specs {@link installedOf} leaves out: of copies that stopped, and of replaced ones that still run. */
export function besideOf(copies: ReadonlyArray<ContainerObservation>, installed: ReadonlyArray<ResolvedServiceSpec>) {
  const beside = copies.filter((copy) => copy.kind === "service_container" && !installed.includes(copy.resolved_spec));
  const specs = (active: boolean) => beside.filter((copy) => ACTIVE.has(copy.runtime.state) === active).map((copy) => copy.resolved_spec);
  return { stopped: specs(false), replaced: specs(true) };
}

const isReady = Schema.is(Schema.Struct({ t: Schema.Literal("ready") }));

/** What the Servers `silent` last ran, by the rows `machine` holds of them, or null when it can't tell. */
async function readLastRan(machine: Machine, silent: ReadonlyArray<string>, namespace: string): Promise<PatchLastRan | null> {
  const signal = AbortSignal.timeout(ANSWER_MS);
  const changes: unknown[] = [];
  try {
    const { lastRan } = await import("@ployz/sdk/config");
    for await (const change of machine.stream("runtime_changes", { compact_machines: true }, { signal })) {
      changes.push(change);
      if (isReady(change)) return lastRan(changes, silent, namespace);
    }
  } catch {
    return null;
  }
  return null;
}

/** What every Server this browser reached runs in `namespace`, read from each one directly. */
export async function readNamespace(fleet: Fleet, namespace: string): Promise<LiveNamespace> {
  type Answer =
    | { readonly server: ServerLink; readonly containers: ContainerObservation[]; readonly volumes: DockerVolume[] }
    | { readonly server: ServerLink; readonly problem: string | null };
  const answers = await Promise.all(fleet.servers.map(async (server): Promise<Answer> => {
    if (server.machine === null) return { server, problem: server.problem };
    try {
      const [listed, volumes] = await Promise.all([
        within(ask<{ containers: ContainerObservation[] }>(server.machine, "list_containers", { environment: "included", namespace }), ANSWER_MS),
        within(ask<{ volumes?: DockerVolume[] }>(server.machine, "list_volumes", {}), ANSWER_MS),
      ]);
      return { server, containers: listed.containers.filter((copy) => copy.namespace === namespace), volumes: volumes.volumes ?? [] };
    } catch (error) {
      return { server, problem: problemOf(error) };
    }
  }));
  const copies = answers.flatMap((answer) => "containers" in answer ? answer.containers : []);
  const services = new Map<string, { id: string; name: string; copies: ContainerObservation[] }>();
  for (const copy of copies) {
    if (copy.kind !== "service_container") continue;
    const { service_id: id, name } = copy.resolved_spec;
    const service = services.get(id) ?? { id, name, copies: [] };
    service.copies.push(copy);
    services.set(id, service);
  }
  const installed = installedOf(copies);
  const unanswered = answers.flatMap((answer) => "problem" in answer ? [{ id: answer.server.id, name: answer.server.name, problem: answer.problem }] : []);
  const entry = answers.find((answer) => "containers" in answer)?.server.machine ?? null;
  return {
    namespace,
    services: [...services.values()].sort((left, right) => left.name.localeCompare(right.name)),
    installed,
    ...besideOf(copies, installed),
    volumes: answers.flatMap((answer) => "volumes" in answer ? answer.volumes : [])
      .filter((volume) => volume.labels["ployz.namespace"] === namespace),
    complete: unanswered.length === 0,
    lastRan: unanswered.length === 0 || entry === null ? null : await readLastRan(entry, unanswered.map((server) => server.id), namespace),
    unanswered,
  };
}

/** One Service by name, in the Namespace it runs in and the place that Namespace is. */
export type NamedService = { readonly namespace: string; readonly place: Place; readonly name: string };

/** Every Service the Servers that answered run, by name in its Namespace, read redacted. */
export async function readNamespaces(fleet: Fleet): Promise<{ services: NamedService[]; complete: boolean }> {
  const [{ placeOf }, answers] = await Promise.all([import("@ployz/sdk/config"), Promise.allSettled(fleet.reached.map((server) =>
    within(ask<{ containers: ContainerObservation[] }>(server.machine, "list_containers", {}), ANSWER_MS)))]);
  const services = new Map<string, NamedService>();
  for (const answer of answers) {
    if (answer.status !== "fulfilled") continue;
    for (const copy of answer.value.containers) {
      if (copy.kind !== "service_container") continue;
      const { namespace } = copy;
      const { name } = copy.resolved_spec;
      services.set(`${namespace}/${name}`, { namespace, place: placeOf(namespace), name });
    }
  }
  const named = [...services.values()].sort((left, right) => left.namespace.localeCompare(right.namespace) || left.name.localeCompare(right.name));
  return {
    services: named,
    complete: fleet.complete && answers.every((answer) => answer.status === "fulfilled"),
  };
}
