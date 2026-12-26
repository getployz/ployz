import type { ContainerObservation, MachineId, MachineRow, Row, RowKind, RowOp, RuntimeChange, RuntimeView, ServiceObservation } from "@ployz/sdk";
import type { RuntimeRowsFold } from "#/modules/runtime/ployz.server";

const keyOf = (row: Row) => {
  switch (row.kind) {
    case "machine": return row.row.machine.id;
    case "container": return row.row.container_id;
    case "volume": return `${row.row.id.machine_id}/${row.row.id.name}`;
    case "certificate": return row.row.hostname;
  }
};

const put = (row: Row): RowOp => ({ op: "put", ...row });

type Slot = { readonly kind: RowKind; readonly key: string; row: Row | null; incomplete: boolean };

/**
 * A stand-in for the SDK's native `RuntimeRows` while tests can't load it: the same methods, enough of its rules
 * for a reader under test (a snapshot stages until ready, ready returns what differs, a live op that changes nothing
 * returns nothing, an incomplete mark keeps the last good row), and Services grouped by `namespace/name`.
 */
export function fakeRuntimeRows(): RuntimeRowsFold {
  let current = new Map<string, Slot>();
  let staging: Map<string, Slot> | null = null;
  let ready = false;
  let entry: MachineId | null = null;
  let at: string | null = null;
  const apply = (slots: Map<string, Slot>, op: RowOp): boolean => {
    if (op.op === "put") {
      const key = keyOf(op);
      const held = slots.get(`${op.kind}:${key}`);
      if (held !== undefined && !held.incomplete && JSON.stringify(held.row) === JSON.stringify(op)) return false;
      slots.set(`${op.kind}:${key}`, { kind: op.kind, key, row: op, incomplete: false });
      return true;
    }
    const id = `${op.kind}:${op.key}`;
    if (op.op === "del") return slots.delete(id);
    const held = slots.get(id);
    if (held?.incomplete) return false;
    slots.set(id, { kind: op.kind, key: op.key, row: held?.row ?? null, incomplete: true });
    return true;
  };
  const fold: RuntimeRowsFold = {
    apply(change: RuntimeChange) {
      if (change.t === "snapshot") {
        entry = change.entry;
        staging = new Map();
        return [];
      }
      if (change.t === "rows") {
        if (staging !== null) {
          for (const op of change.ops) apply(staging, op);
          at = change.at;
          return [];
        }
        if (!ready) throw new Error("Runtime rows arrived before the stream's snapshot began");
        at = change.at;
        return change.ops.filter((op) => apply(current, op));
      }
      if (staging === null) throw new Error("Runtime changes said ready without a snapshot to finish");
      const next = staging;
      staging = null;
      for (const [id, slot] of next) if (slot.row === null) slot.row = current.get(id)?.row ?? null;
      const ops: RowOp[] = [];
      for (const [id, slot] of current) if (!next.has(id)) ops.push({ op: "del", kind: slot.kind, key: slot.key });
      for (const [id, slot] of next) {
        if (JSON.stringify(current.get(id)) === JSON.stringify(slot)) continue;
        if (slot.row !== null) ops.push(put(slot.row));
        if (slot.incomplete) ops.push({ op: "incomplete", kind: slot.kind, key: slot.key });
      }
      current = next;
      ready = true;
      return ops;
    },
    ready: () => ready,
    view(): RuntimeView {
      const rows = [...current.values()].flatMap((slot) => (slot.row === null ? [] : [slot.row]));
      const machines = rows.flatMap((row) => (row.kind === "machine" ? [row.row] : []));
      const containers = rows.flatMap((row) => (row.kind === "container" ? [row.row] : []));
      const snapshotEntry = entry;
      if (snapshotEntry === null) throw new Error("Runtime rows have no snapshot yet");
      return {
        entry: snapshotEntry,
        at,
        machines,
        containers,
        volumes: rows.flatMap((row) => (row.kind === "volume" ? [row.row] : [])),
        certificates: rows.flatMap((row) => (row.kind === "certificate" ? [row.row] : [])),
        incomplete: [...current.values()].flatMap((slot) => (slot.incomplete ? [{ kind: slot.kind, key: slot.key }] : [])),
        services: servicesOf(containers),
        effective_build_concurrency: Object.fromEntries(machines.map(({ machine }) => [machine.id, machine.build_concurrency ?? 1])),
        joined_at: {},
      };
    },
    machines() {
      const { machines, incomplete, effective_build_concurrency, joined_at } = fold.view();
      return { machines, incomplete: incomplete.filter((row) => row.kind === "machine"), effective_build_concurrency, joined_at };
    },
  };
  return fold;
}

function servicesOf(containers: readonly ContainerObservation[]): ServiceObservation[] {
  const services = new Map<string, ServiceObservation>();
  for (const container of containers) {
    const identity = `${container.namespace}/${container.resolved_spec.name}`;
    const service = services.get(identity) ?? { identity, service_id: container.resolved_spec.service_id, containers: [], hook_containers: [] };
    if (container.kind === "service_container") service.containers.push(container);
    else service.hook_containers.push(container);
    services.set(identity, service);
  }
  return [...services.values()].sort((a, b) => (a.identity < b.identity ? -1 : 1));
}

/** One stream that sends `views` in turn: the first as its snapshot, each later one as the puts and deletes that reach it. */
export async function* changesOf(entry: string, views: readonly (readonly Row[])[]): AsyncGenerator<RuntimeChange> {
  let before = new Map<string, Row>();
  for (const [index, view] of views.entries()) {
    const rows = new Map(view.map((row) => [`${row.kind}:${keyOf(row)}`, row]));
    const ops: RowOp[] = [
      ...[...before].filter(([id]) => !rows.has(id)).map(([, row]): RowOp => ({ op: "del", kind: row.kind, key: keyOf(row) })),
      ...view.map(put),
    ];
    const at = new Date(Date.UTC(2026, 10, 30, 0, 0, index)).toISOString();
    if (index === 0) {
      // SAFETY: the SDK brands the entry's Machine id; tests name entries by plain strings.
      yield { t: "snapshot", entry: entry as MachineId };
      yield { t: "rows", ops, at };
      yield { t: "ready" };
    } else yield { t: "rows", ops, at };
    before = rows;
  }
}

/** The rows of a view: what a stream that serves it sends. */
export const rowsOfView = (view: Pick<RuntimeView, "machines" | "containers" | "volumes" | "certificates">): Row[] => [
  ...view.machines.map((row: MachineRow): Row => ({ kind: "machine", row })),
  ...view.containers.map((row): Row => ({ kind: "container", row })),
  ...view.volumes.map((row): Row => ({ kind: "volume", row })),
  ...view.certificates.map((row): Row => ({ kind: "certificate", row })),
];
