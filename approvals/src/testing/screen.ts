/** What a person sees of a deploy, as text, from the page's own view on just enough of a document to hold it. */
import type { ContainerObservation, RequestedServiceSpec, ResolvedServiceSpec } from "@ployz/sdk";
import { patchVersions } from "@ployz/sdk/authority";
import { readDeploy } from "../deploy.ts";
import { Refusal } from "../refusal.ts";
import type { DeployRequest } from "../request.ts";
import type { Live } from "../servers.ts";
import { deploy } from "../view.ts";
import { MACHINES, NAMESPACE } from "./full-spec.ts";

class Part {
  readonly kids: (Part | string)[] = [];
  readonly props = new Map<string, string>();

  constructor(readonly tag: string) {}

  setAttribute(name: string, value: string) {
    this.props.set(name, value);
  }

  append(...kids: (Part | string)[]) {
    this.kids.push(...kids);
  }

  /** Its text, one line an element, leaving out what `skip` holds. */
  text(skip: (part: Part) => boolean): string {
    return this.kids.filter((kid) => typeof kid === "string" || !skip(kid)).map((kid) => typeof kid === "string" ? kid : kid.text(skip)).join("|");
  }

  find(wanted: (part: Part) => boolean): Part[] {
    return this.kids.flatMap((kid) => typeof kid === "string" ? [] : [...wanted(kid) ? [kid] : [], ...kid.find(wanted)]);
  }
}
Object.assign(globalThis, { document: { createElement: (tag: string) => new Part(tag) } });

const isUnsigned = (part: Part) => /\b(unsigned|beside)\b/u.test(part.props.get("class") ?? "");
const isFolded = (part: Part) => part.tag === "details";
const isChecks = (part: Part) => part.props.get("class") === "check";

export type Seen = {
  /** What stands on the page as signed, without opening anything. */
  readonly signed: string;
  /** What it says the passkey doesn't cover, or that this leaves alone. */
  readonly unsigned: string;
  /** What's under “Check these first”. */
  readonly checks: string;
  /** What the passkey answers, and the statement of each Service it names. */
  readonly bundle: string;
  readonly statements: readonly string[];
  readonly specs: string;
};
export type Look = Seen | { readonly refused: string };

export const TERMS = { cluster: `${"A".repeat(43)}=`, operation: "0".repeat(32), issued_at: 1, expires_at: 2 };

export const running = (resolved_spec: ResolvedServiceSpec, on = 0) => ({
  container_id: `${on + 1}`.repeat(64), display_name: resolved_spec.name, created_at_unix_nanos: 0, machine_id: MACHINES[on]?.id, namespace: NAMESPACE,
  kind: "service_container", runtime: { state: "running", health: "unconfigured" }, effective_healthcheck: null, resolved_spec, address: null, labels: {},
}) as unknown as ContainerObservation;

/** `spec` as the Server that runs it lists it, each managed Volume under its name in the Namespace. */
export const asRunning = (spec: RequestedServiceSpec, service_id: string) => ({
  ...spec, service_id, volumes: (spec.volumes ?? []).map(({ reference, source }) => ({ reference, source: source.kind !== "ordinary" && source.kind !== "provisioned" ? source
    : { ...source, name: `${NAMESPACE}_${source.name}`, scope: { namespace: NAMESPACE, logical_name: source.name } } })),
}) as unknown as ResolvedServiceSpec;

export const live = (containers: readonly ContainerObservation[], silent: readonly string[] = []): Live =>
  ({ containers, silent, servers: MACHINES, answered: MACHINES.map(({ name }) => name).filter((name) => !silent.includes(name)) });

/** The page's answer to a request, or why it refuses. Anything but a refusal of its own is thrown on. */
export function look(request: Pick<DeployRequest, "patch"> & Partial<DeployRequest>, now: Live): Look {
  try {
    const read = readDeploy({ kind: "deploy", cluster: "", servers: [], members: [], pins: {}, first_on: {}, ...request }, now);
    const page = new Part("main");
    page.append(...deploy(read, now).filter((part) => part !== null && part !== false) as unknown as Part[]);
    const { bundle, steps } = patchVersions({ ...TERMS, namespace: read.namespace, specs: read.specs });
    return {
      signed: page.text((part) => isUnsigned(part) || isFolded(part)), unsigned: page.find(isUnsigned).map((part) => part.text(() => false)).join("|"),
      checks: page.find(isChecks).map((part) => part.text(() => false)).join("|"),
      bundle, statements: steps.map(({ body }) => body), specs: JSON.stringify([read.specs, read.removals]),
    };
  } catch (error) {
    if (error instanceof Refusal) return { refused: error.message };
    throw error;
  }
}
