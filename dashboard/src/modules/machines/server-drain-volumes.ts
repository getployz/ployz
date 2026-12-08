import type { QualifiedService, RuntimeView } from "@ployz/sdk";
import { listNames } from "#/lib/plural";
import { splitQualifiedService } from "#/modules/machines/server-services";

type Container = RuntimeView["containers"][number];

/**
 * Why a Service the Engine left on its drained Server for its data stays: for a reason Cloud names, because it writes its
 * Managed volume alone and moves only with `ployz service move`, or because it mounts a folder or a Docker volume,
 * which the Engine's own words already name.
 */
export type DataCheck =
  | { readonly kind: "stays"; readonly why: string }
  | { readonly kind: "writer" }
  | { readonly kind: "engine" };

const mountsVolume = (container: Container, dockerVolume: string) =>
  container.resolved_spec.volumes.some(({ source }) => source.kind === "provisioned" && source.name === dockerVolume);

const serviceName = (container: Container) => container.resolved_spec.name;

/** Why the Service's data keeps it on `machineId`, read from the frame: a Deploy may have changed it since the Engine looked. */
export function dataCheck(frame: RuntimeView, service: QualifiedService, machineId: string): DataCheck {
  const { namespace, name } = splitQualifiedService(service);
  const own = (container: Container) => container.namespace === namespace && serviceName(container) === name;
  const here = frame.containers.filter((container) => container.machine_id === machineId && container.kind === "service_container" && own(container));
  const [spec] = [...here].sort((a, b) => b.created_at_unix_nanos - a.created_at_unix_nanos);
  if (spec === undefined) return { kind: "stays", why: "it no longer runs here" };
  if (frame.containers.some((container) => own(container) && container.resolved_spec.mode.mode === "global")) {
    return { kind: "stays", why: "it runs on every server, and a move takes a Service with a replica count" };
  }
  const lasting = spec.resolved_spec.volumes.filter(({ source }) => source.kind !== "tmpfs");
  if (lasting.some(({ source }) => source.kind !== "provisioned")) return { kind: "engine" };
  const [one, ...more] = lasting;
  if (one === undefined || one.source.kind !== "provisioned") return { kind: "engine" };
  // A Volume's reference is its id, not the name its user gave it, so a reason counts Volumes rather than naming one.
  if (more.length > 0) return { kind: "stays", why: `it mounts ${lasting.length} volumes, and a move takes one` };
  const dockerVolume = one.source.name;
  const users = frame.containers.filter((container) => mountsVolume(container, dockerVolume));
  const others = users.filter((container) => !own(container) || container.machine_id !== machineId);
  if (others.length > 0) {
    const named = [...new Set(others.map((container) => container.machine_id === machineId ? serviceName(container) : container.display_name))];
    return { kind: "stays", why: `it shares its volume with ${listNames(named)}` };
  }
  if ((spec.resolved_spec.container.shared_writes ?? []).includes(one.reference)) {
    return { kind: "stays", why: "its volume allows shared writes, and a move takes a volume one service writes" };
  }
  return { kind: "writer" };
}

/** Why the drain dialog says a Service whose data is on the Server stays. */
export const dataWhy = (check: DataCheck): string => {
  switch (check.kind) {
    case "stays":
      return check.why;
    case "writer":
      return WRITES;
    case "engine":
      return "it uses a folder or a Docker volume here";
  }
};

const WRITES = "it writes a volume here";

/** Why a drain leaves `service`, which writes its volume alone, with the commands that move it. */
export const writerStays = (service: QualifiedService) =>
  `${WRITES}; move it with ployz service move ${splitQualifiedService(service).name} --to <another server>, then ployz deploy`;
