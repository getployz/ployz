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

/** The same for Servers that join a page already showing some, long enough for it to read those first. */
const GATHER_MORE_MS = 1_000;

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

/** `work`'s answer, or a refusal once `ms` passed without one. */
export const within = <T,>(work: Promise<T>, ms: number) =>
  Promise.race([work, new Promise<never>((_, reject) => setTimeout(() => reject(new Error("The Server didn't answer in time.")), ms))]);

/** A Machine RPC's answer within `ms`, typed as the Machine's RPC catalog names it for `command`. */
export async function ask<Answer>(machine: Pick<Machine, "call">, command: string, payload: Parameters<Machine["call"]>[1], ms = ANSWER_MS): Promise<Answer> {
  // SAFETY: the daemon answers each command with the payload its catalog entry names; callers name that type.
  return (await within(machine.call(command, payload), ms)) as Answer;
}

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
    /** Whether every dial has ended. Until then a Server may still join or refuse the rest, so nothing is sealed or signed. */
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
  (await ask<{ machines: MachineObservation[] }>(machine, "list_machines", {})).machines;

/**
 * Connect to the Servers Cloud names, in its order, until one lists the Cluster's Servers. That list is the Fleet's: the
 * Servers, not Cloud, say which Servers there are and how to reach them, and no later answer replaces it. Every Server
 * on it is then dialed at once by the Management Identity listed there, and `show` gets the Fleet as each proves it holds
 * the Sealing key it reports. The returned Fleet is final. Two Servers that report different keys refuse all of it,
 * however late the second one answers, and proven or not: an honest Server can be unable to prove its key. Aborting
 * `left` closes every connection, those still opening included, and throws.
 */
export async function openFleet(
  terms: Terms,
  show: (fleet: Fleet) => void,
  left: AbortSignal,
  net: { readonly dial: (identity: string) => Promise<Machine>; readonly proves: typeof proves } = { dial, proves },
): Promise<Fleet> {
  left.throwIfAborted();
  const visit = crypto.randomUUID();
  const open = new Set<Machine>();
  const drop = (machine: Machine) => {
    if (open.delete(machine)) void machine.close().catch(() => {});
  };
  const over = new AbortController();
  const stopped = new Promise<void>((resolve) => {
    over.signal.addEventListener("abort", () => {
      open.forEach(drop);
      resolve();
    }, { once: true });
  });
  left.addEventListener("abort", () => over.abort(), { once: true });

  const reach = async (identity: string) => {
    const machine = await inTime(net.dial(identity));
    open.add(machine);
    if (over.signal.aborted) drop(machine);
    over.signal.throwIfAborted();
    return machine;
  };

  let entry: { readonly machine: Machine; readonly identity: string; readonly machines: ReadonlyArray<MachineObservation> } | null = null;
  const problems = new Map<string, string>();
  for (const { id, identity } of terms.servers) {
    try {
      const machine = await reach(identity);
      entry = { machine, identity, machines: await listMachines(machine) };
      break;
    } catch (error) {
      left.throwIfAborted();
      open.forEach(drop);
      problems.set(id, problemOf(error));
    }
  }
  if (entry === null) {
    return new Fleet(terms.servers.map(({ id, name }) => ({ id, name, region: null, machine: null, problem: problems.get(id) ?? "Not reached." })), null, true, visit);
  }
  const { parseRegion } = await import("@ployz/sdk/config");
  left.throwIfAborted();

  const opened = entry;
  let reported: string | null = null;
  let cluster: string | null = null;
  let disagreed = false;
  const join = async (identity: string): Promise<Pick<ServerLink, "machine" | "problem">> => {
    let machine: Machine | null = null;
    try {
      machine = identity === opened.identity ? opened.machine : await reach(identity);
      const key = sealingKey(await ask<MachineDetails>(machine, "inspect", {}));
      if (key === null) throw new Error("It doesn't hold your cluster's key.");
      if (key !== (reported ??= key)) {
        disagreed = true;
        over.abort();
      }
      over.signal.throwIfAborted();
      // Reporting the key, which is public, proves nothing.
      const problem = await net.proves(machine, key);
      if (problem !== null) throw new Error(problem);
      cluster = key;
      return { machine, problem };
    } catch (error) {
      if (machine !== null) drop(machine);
      return { machine: null, problem: problemOf(error) };
    }
  };

  /** One for each entry of the list, in its order: a list that repeats a Server keeps both. */
  const links: ServerLink[] = [];
  let shown = false;
  let gathering: ReturnType<typeof setTimeout> | undefined;
  const settle = (at: number, link: ServerLink) => {
    links[at] = link;
    if (over.signal.aborted) return;
    gathering ??= setTimeout(() => {
      gathering = undefined;
      const fleet = new Fleet([...links], cluster, false, visit);
      if (fleet.reached.length === 0) return;
      shown = true;
      show(fleet);
    }, shown ? GATHER_MORE_MS : GATHER_MS);
  };
  /** One join for each identity, which every Server listed under it shares. */
  const joins = new Map<string, ReturnType<typeof join>>();
  const settling = opened.machines.map(async (observation, at) => {
    const { id, name } = observation.machine;
    const link = { id, name, region: regionOf(observation, parseRegion), machine: null, problem: null };
    links[at] = link;
    const identity = identityOf(observation);
    if (identity === null) return settle(at, { ...link, problem: "It doesn't say how to reach it. Upgrade it." });
    const joining = joins.get(identity) ?? join(identity);
    joins.set(identity, joining);
    settle(at, { ...link, ...await joining });
  });
  if (!joins.has(opened.identity)) drop(opened.machine);

  await Promise.race([Promise.all(settling), stopped]);
  clearTimeout(gathering);
  left.throwIfAborted();
  if (!disagreed) return new Fleet(links, cluster, true, visit);
  const problem = "Your servers don't agree on the cluster's key.";
  return new Fleet(links.map((link) => ({ ...link, machine: null, problem })), null, true, visit);
}

/** What every Server of `fleet` answers `command` with, asked at once, and the names of those without an answer. */
export async function askAll<Answer>(fleet: Fleet, command: string, payload: Readonly<Record<string, string>>) {
  const asked = await Promise.all(fleet.servers.map(async ({ name, machine }) => ({
    server: name, answer: machine === null ? null : await ask<Answer>(machine, command, payload).catch(() => null),
  })));
  return {
    answers: asked.flatMap(({ server, answer }) => answer === null ? [] : [{ server, answer }]),
    silent: asked.flatMap(({ server, answer }) => answer === null ? [server] : []),
  };
}

const base64 = (bytes: Uint8Array) => btoa(String.fromCharCode(...bytes));

/** Why `machine` didn't prove it holds the Cluster's Sealing key `cluster`, or null when it did. */
export async function proves(machine: Pick<Machine, "call">, cluster: string): Promise<string | null> {
  const { sealClusterProof } = await import("@ployz/sdk/authority");
  const nonce = crypto.getRandomValues(new Uint8Array(32));
  try {
    const proof = sealClusterProof(cluster, secret(), nonce);
    const answer = await ask<ClusterProven>(machine, "prove_cluster", { proof });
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
  /** The Fleet it was read from. What signs, seals, rolls back or picks a Server waits for a read of a settled one. */
  readonly fleet: Fleet;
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
        ask<{ containers: ContainerObservation[] }>(server.machine, "list_containers", { environment: "included", namespace }),
        ask<{ volumes?: DockerVolume[] }>(server.machine, "list_volumes", {}),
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
    fleet,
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

export type LiveVolume = {
  readonly namespace: string;
  readonly environment: string;
  readonly name: string;
  readonly docker: string;
  readonly origin: string;
  readonly backable: boolean;
};

export async function readVolumes(fleet: Fleet): Promise<{ fleet: Fleet; volumes: LiveVolume[] }> {
  const [{ volumeOrigin }, { environmentLabel }, { answers }] = await Promise.all([
    import("@ployz/sdk/config"), import("#/modules/places/places"), askAll<{ containers: ContainerObservation[] }>(fleet, "list_containers", {}),
  ]);
  if (answers.length === 0) throw new Error("Your servers didn't answer. Try again.");
  const volumes = new Map<string, LiveVolume>();
  for (const { namespace, resolved_spec: spec } of answers.flatMap(({ answer }) => answer.containers)) {
    for (const { source } of spec.volumes ?? []) {
      if (source.kind !== "provisioned") continue;
      const origin = volumeOrigin(source.name, source.birth ?? null);
      const prefix = `${namespace}_`;
      volumes.set(origin, {
        namespace,
        environment: environmentLabel(namespace),
        name: source.name.startsWith(prefix) ? source.name.slice(prefix.length) : source.name,
        docker: source.name,
        origin,
        backable: spec.mode.mode !== "global" && (volumes.get(origin)?.backable ?? true),
      });
    }
  }
  return { fleet, volumes: [...volumes.values()].sort((left, right) => left.name.localeCompare(right.name) || left.namespace.localeCompare(right.namespace)) };
}

/** One Service by name, in the Namespace it runs in and the place that Namespace is. */
export type NamedService = { readonly namespace: string; readonly place: Place; readonly name: string };

/** Every Service the Servers that answered run, by name in its Namespace, read redacted. */
export async function readNamespaces(fleet: Fleet): Promise<{ fleet: Fleet; services: NamedService[]; complete: boolean }> {
  const [{ placeOf }, { answers, silent }] = await Promise.all([import("@ployz/sdk/config"), askAll<{ containers: ContainerObservation[] }>(fleet, "list_containers", {})]);
  const services = new Map<string, NamedService>();
  for (const { answer } of answers) {
    for (const copy of answer.containers) {
      if (copy.kind !== "service_container") continue;
      const { namespace } = copy;
      const { name } = copy.resolved_spec;
      services.set(`${namespace}/${name}`, { namespace, place: placeOf(namespace), name });
    }
  }
  const named = [...services.values()].sort((left, right) => left.namespace.localeCompare(right.namespace) || left.name.localeCompare(right.name));
  return {
    fleet,
    services: named,
    complete: silent.length === 0,
  };
}
