import { refusalFor } from "#/modules/organization/permissions";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";
import type { BuildConcurrencyChange, ServerPolicyChange } from "./server-policy";
import { requestServerPolicyChangeServerFn } from "./server-policy.functions";
import { POOL_LABEL } from "#/modules/runtime/runtime-row-projection";

export const OPERATE_REFUSED = refusalFor("servers:operate", "change how a server runs");

const POLICY_STALL_AFTER_MS = 60_000;

type Pending = { readonly change: ServerPolicyChange; readonly sentAt: string; readonly stalled: boolean };

export function useServerPolicy(machine: RuntimeMachineRecord, organizationSlug: string, settingName: string) {
  const [pending, setPending] = useState<Pending | null>(null);
  const pool = machine.labels[POOL_LABEL] ?? null;
  const settled = pending !== null && machine.observedAt !== pending.sentAt
    && policyChangeObserved({ ...machine, pool }, pending.change);

  useEffect(() => {
    if (settled) setPending(null);
  }, [settled]);

  useEffect(() => {
    if (pending === null || pending.stalled) return;
    const timer = setTimeout(() => {
      setPending((current) => (current === null ? null : { ...current, stalled: true }));
    }, POLICY_STALL_AFTER_MS);
    return () => clearTimeout(timer);
  }, [pending]);

  function request(change: ServerPolicyChange) {
    setPending((current) => ({ change: { ...current?.change, ...change }, sentAt: machine.observedAt, stalled: false }));
    requestServerPolicyChangeServerFn({
      data: { organizationSlug, machineId: machine.id, change },
    }).catch((error: Error) => {
      setPending(null);
      toast.error(toErrorMessage(error, `Could not change ${settingName} for ${machine.name}`));
    });
  }

  const change = pending?.change;
  const concurrency: BuildConcurrencyChange =
    change?.buildConcurrency ?? machine.buildConcurrency ?? "automatic";
  return {
    acceptsBuilds: change?.acceptsBuilds ?? machine.acceptsBuilds,
    acceptsServices: change?.acceptsServices ?? machine.acceptsServices,
    concurrency,
    region: change?.region !== undefined ? change.region : machine.region,
    pool: change?.pool !== undefined ? change.pool : pool,
    applying: pending !== null && !pending.stalled,
    stalled: pending?.stalled === true,
    // The Server reports what it enforces; while automatic, that is the automatic value.
    automatic: machine.buildConcurrency === null ? machine.effectiveBuildConcurrency : null,
    request,
    retry: () => { if (change !== undefined) request(change); },
  };
}

/** Whether Runtime observation already shows every value of `change`. */
export function policyChangeObserved(
  observed: {
    acceptsBuilds: boolean;
    acceptsServices: boolean;
    acceptsIngress: boolean;
    buildConcurrency: number | null;
    region: string | null;
    pool?: string | null;
  },
  change: ServerPolicyChange,
): boolean {
  return (
    (change.acceptsBuilds === undefined ||
      change.acceptsBuilds === observed.acceptsBuilds) &&
    (change.acceptsServices === undefined ||
      change.acceptsServices === observed.acceptsServices) &&
    (change.acceptsIngress === undefined ||
      change.acceptsIngress === observed.acceptsIngress) &&
    (change.buildConcurrency === undefined ||
      change.buildConcurrency === (observed.buildConcurrency ?? "automatic")) &&
    (change.region === undefined || change.region === observed.region) &&
    (change.pool === undefined || change.pool === (observed.pool ?? null))
  );
}
