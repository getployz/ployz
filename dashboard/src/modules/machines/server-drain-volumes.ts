import type { QualifiedService, RuntimeView } from "@ployz/sdk";
import { listNames } from "#/lib/plural";
import { splitQualifiedService } from "#/modules/machines/server-services";
import { scopeFlags } from "#/modules/operations/scope-flags";

type Container = RuntimeView["containers"][number];

export type DataCheck =
  | { readonly kind: "named"; readonly why: string }
  | { readonly kind: "writes_alone" }
  | { readonly kind: "unmanaged_mount" };

const mountsVolume = (container: Container, dockerVolume: string) =>
  container.resolved_spec.volumes.some(({ source }) => source.kind === "provisioned" && source.name === dockerVolume);

const serviceName = (container: Container) => container.resolved_spec.name;

export const otherMounts = (container: Container, dockerVolume: string) =>
  container.resolved_spec.volumes.filter(({ source }) => source.kind !== "tmpfs" && !(source.kind === "provisioned" && source.name === dockerVolume));

export function handOverRefusal(container: Container, dockerVolume: string): string | null {
  if (container.resolved_spec.update.order === "start_first") return "it starts a new copy before the old one stops, and a move stops it first";
  if (otherMounts(container, dockerVolume).length > 0) return "it mounts other volumes too, and a move takes one";
  return null;
}

export function dataCheck(frame: RuntimeView, service: QualifiedService, machineId: string): DataCheck {
  const { namespace, name } = splitQualifiedService(service);
  const own = (container: Container) => container.namespace === namespace && serviceName(container) === name;
  const here = frame.containers.filter((container) => container.machine_id === machineId && container.kind === "service_container" && own(container));
  const [spec] = [...here].sort((a, b) => b.created_at_unix_nanos - a.created_at_unix_nanos);
  if (spec === undefined) return { kind: "named", why: "it no longer runs here" };
  if (frame.containers.some((container) => own(container) && container.resolved_spec.mode.mode === "global")) {
    return { kind: "named", why: "it runs on every server, and a move takes a Service with a replica count" };
  }
  const lasting = spec.resolved_spec.volumes.filter(({ source }) => source.kind !== "tmpfs");
  if (lasting.some(({ source }) => source.kind !== "provisioned")) return { kind: "unmanaged_mount" };
  const [one, ...more] = lasting;
  if (one === undefined || one.source.kind !== "provisioned") return { kind: "unmanaged_mount" };
  // A Volume's reference is its id, not the name its user gave it, so a reason counts Volumes rather than naming one.
  if (more.length > 0) return { kind: "named", why: `it mounts ${lasting.length} volumes, and a move takes one` };
  const dockerVolume = one.source.name;
  const users = frame.containers.filter((container) => mountsVolume(container, dockerVolume));
  const others = users.filter((container) => !own(container) || container.machine_id !== machineId);
  if (others.length > 0) {
    const named = [...new Set(others.map((container) => container.machine_id === machineId ? serviceName(container) : container.display_name))];
    return { kind: "named", why: `it shares its volume with ${listNames(named)}` };
  }
  if ((spec.resolved_spec.container.shared_writes ?? []).includes(one.reference)) {
    return { kind: "named", why: "its volume allows shared writes, and a move takes a volume one service writes" };
  }
  const refusal = handOverRefusal(spec, dockerVolume);
  if (refusal !== null) return { kind: "named", why: `${WRITES} and can't move: ${refusal}` };
  return { kind: "writes_alone" };
}

export const dataWhy = (check: DataCheck): string => {
  switch (check.kind) {
    case "named":
      return check.why;
    case "writes_alone":
      return `${WRITES}. Use Move to… on its volume, then deploy`;
    case "unmanaged_mount":
      return "it uses a folder or a Docker volume here";
  }
};

const WRITES = "it writes a volume here";

export const writerStays = (service: QualifiedService, owner: { readonly project: string; readonly environment: string } | undefined) => {
  if (owner === undefined) return WRITES;
  const scope = scopeFlags(owner);
  return `${WRITES}; move it with ployz service move ${splitQualifiedService(service).name} --to <another server> ${scope}, then ployz deploy ${scope}`;
};
