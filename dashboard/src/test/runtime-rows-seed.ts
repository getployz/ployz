import type { CollectionScope } from "#/collections/scope";
import {
  getRuntimeRows,
  type RuntimeContainerRow,
  type RuntimeHubStatus,
  type RuntimeMachineRecord,
  type RuntimeRow,
  type RuntimeRowKind,
} from "#/modules/runtime/runtime.collection";

/** A Machine record as its row: what the hub sends for it. */
export function machineRowOf(record: RuntimeMachineRecord): Extract<RuntimeRow, { kind: "machine" }> {
  const { storage: _storage, unanswered, observedContainerCount: _count, observedAt: _at, ...row } = record;
  return { kind: "machine", key: row.id, incomplete: false, row: { ...row, heard: unanswered ? "unanswered" : row.heard } };
}

export function containerRowOf(container: RuntimeContainerRow): Extract<RuntimeRow, { kind: "container" }> {
  return { kind: "container", key: container.id, incomplete: false, row: container };
}

/** A Container row of Service `identity`, `namespace/name`. */
export function containerRow(
  id: string, machineId: string, identity: string, extra: Partial<RuntimeContainerRow> = {},
): RuntimeContainerRow {
  const [namespace = ""] = identity.split("/");
  return {
    id, displayName: id, machineId, namespace, kind: "service_container", runtime: { state: "running", health: "healthy" },
    identity, serviceId: "a".repeat(32), createdAt: 0, published: [], ...extra,
  };
}

/** What the tab shows once the hub is live with these rows, as the events stream would land them. */
export function showRuntime(organizationSlug: string, scope: CollectionScope, input: {
  readonly machines?: readonly RuntimeMachineRecord[];
  readonly containers?: readonly RuntimeContainerRow[];
  readonly incomplete?: readonly { readonly kind: RuntimeRowKind; readonly key: string }[];
  readonly at?: string;
  readonly status?: RuntimeHubStatus;
}) {
  const rows = getRuntimeRows(organizationSlug, scope);
  const incomplete = (input.incomplete ?? []).map((row): RuntimeRow => ({ kind: row.kind, key: row.key, incomplete: true, row: null }));
  rows.receive({ name: "runtime.status", data: input.status ?? { status: "live" } });
  rows.receive({
    name: "runtime.snapshot",
    data: {
      rows: [...(input.machines ?? []).map(machineRowOf), ...(input.containers ?? []).map(containerRowOf), ...incomplete],
      at: input.at ?? "2026-11-19T00:00:00Z",
    },
  });
  rows.receive({ name: "runtime.ready", data: {} });
  return rows;
}
