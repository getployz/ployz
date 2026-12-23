/** Each Service an Environment runs, as Cloud's runtime rows show it: what a signed-in person sees with no passkey. */
import { offlineServers } from "#/modules/machines/server-status";
import { splitQualifiedService } from "#/modules/machines/server-services";
import { requirements, serversLacking } from "#/modules/runtime/daemon-compat";
import type { RuntimeContainerRow, RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";
import { containerServing } from "#/modules/runtime/services-online";
import type { Copy } from "./environment-model";
import type { ServiceAction, ServiceControl } from "./service-control.server";

type Server = Pick<RuntimeMachineRecord, "id" | "name" | "membership" | "unanswered" | "capabilities">;

export type ServiceRun = {
  readonly name: string;
  /** The hostnames it answers on the web. */
  readonly hosts: ReadonlyArray<string>;
  /** Its copies on Servers that answer. */
  readonly copies: ReadonlyArray<Copy>;
  /** How many of them take requests now. */
  readonly serving: number;
  /** Servers with a copy that read Offline, so what it does now is unknown. */
  readonly offline: ReadonlyArray<string>;
  /** Every Server that reads Offline, with a copy or not: a copy may not come back while one is. */
  readonly serversOff: ReadonlyArray<string>;
  /** Servers with a copy whose Ployz is too old to be asked. */
  readonly outdated: ReadonlyArray<string>;
};

export function serviceRuns(containers: ReadonlyArray<RuntimeContainerRow>, servers: ReadonlyArray<Server>, namespace: string): ServiceRun[] {
  const off = offlineServers(servers);
  const byName = new Map<string, RuntimeContainerRow[]>();
  for (const container of containers) {
    if (container.namespace !== namespace || container.kind !== "service_container") continue;
    const { name } = splitQualifiedService(container.identity);
    byName.set(name, [...byName.get(name) ?? [], container]);
  }
  const serverName = (id: string) => servers.find((server) => server.id === id)?.name ?? id.slice(0, 12);
  const serversOff = servers.filter((server) => off.has(server.id)).map((server) => server.name).sort();
  return [...byName].sort(([left], [right]) => left.localeCompare(right)).map(([name, all]) => {
    const seen = all.filter((container) => !off.has(container.machineId));
    const hosting = servers.filter((server) => seen.some((container) => container.machineId === server.id));
    return {
      name,
      hosts: [...new Set(all.flatMap((container) => container.published))].sort(),
      copies: seen.map(({ machineId, runtime }) => ({
        machine: serverName(machineId), state: runtime?.state ?? "unknown", health: runtime?.health ?? null, stopped: runtime?.stopped === true, unrouted: runtime?.unrouted === true,
      })),
      serving: seen.filter(containerServing).length,
      offline: [...new Set(all.filter((container) => off.has(container.machineId)).map((container) => serverName(container.machineId)))].sort(),
      serversOff,
      outdated: serversLacking(hosting, requirements.ensureContainer),
    };
  });
}

const CHANGED = { restart: "restarted", stop: "stopped", start: "started" } satisfies Record<ServiceAction, string>;
const DOING = { restart: "restarting", stop: "stopping", start: "starting" } satisfies Record<ServiceAction, string>;

/** What a person still needs to know after `action`: nothing when every copy did as asked. */
export function leftToSay(run: ServiceRun, action: ServiceAction, result: ServiceControl): string[] {
  if (!result.finished) {
    const running = run.copies.filter((copy) => copy.state === "running").length;
    if ((action === "stop" && running === 0) || (action === "start" && running === run.copies.length)) return [];
    return [`Still ${DOING[action]}. It finishes even if you close this tab.`];
  }
  const has = new Set([...run.copies.map((copy) => copy.machine), ...run.offline]);
  const silent = result.unanswered.filter((server) => has.has(server));
  return [
    ...result.failed.map(({ server, reason }) => `${server}: ${reason}`),
    ...(result.untouched.length === 0 ? [] : [`Not restarted on ${result.untouched.join(", ")}.`]),
    ...(silent.length === 0 ? [] : [`${silent.join(", ")} didn't answer, so its copy wasn't ${CHANGED[action]}.`]),
  ];
}
