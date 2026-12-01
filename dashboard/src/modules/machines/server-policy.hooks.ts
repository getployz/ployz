import { refusalFor } from "#/modules/organization/permissions";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";
import { type BuildConcurrencyChange, policyChangeObserved, type ServerPolicyChange } from "./server-policy";
import { requestServerPolicyChangeServerFn } from "./server-policy.functions";
import { POOL_LABEL } from "#/modules/runtime/runtime-row-projection";

export const OPERATE_REFUSED = refusalFor("servers:operate", "change how a server runs");

/** How long a requested Server Policy change may take to appear in observation. */
const POLICY_APPLY_TIMEOUT_MS = 60_000;

/**
 * Server Policy is read back from Runtime observation. A requested change shows at once and settles when observation
 * catches up; if it never does, the page returns to what the Server reports and says so. `what` names the setting in
 * the toasts: "build settings", "services setting".
 */
export function useServerPolicy(machine: RuntimeMachineRecord, organizationSlug: string, what: string) {
  const [pending, setPending] = useState<ServerPolicyChange | null>(null);
  const pool = machine.labels[POOL_LABEL] ?? null;
  const settled = pending !== null && policyChangeObserved({ ...machine, pool }, pending);

  useEffect(() => {
    if (settled) setPending(null);
  }, [settled]);

  useEffect(() => {
    if (pending === null) return;
    const timer = setTimeout(() => {
      setPending(null);
      toast.error(`${machine.name} has not applied the ${what} yet`);
    }, POLICY_APPLY_TIMEOUT_MS);
    return () => clearTimeout(timer);
  }, [pending, machine.name, what]);

  function request(change: ServerPolicyChange) {
    setPending((current) => ({ ...current, ...change }));
    requestServerPolicyChangeServerFn({
      data: { organizationSlug, machineId: machine.id, change },
    }).catch((error: Error) => {
      setPending(null);
      toast.error(toErrorMessage(error, `Could not change ${what} for ${machine.name}`));
    });
  }

  const concurrency: BuildConcurrencyChange =
    pending?.buildConcurrency ?? machine.buildConcurrency ?? "automatic";
  return {
    acceptsBuilds: pending?.acceptsBuilds ?? machine.acceptsBuilds,
    acceptsServices: pending?.acceptsServices ?? machine.acceptsServices,
    concurrency,
    region: pending?.region !== undefined ? pending.region : machine.region,
    regionQueued: pending?.region !== undefined,
    pool: pending?.pool !== undefined ? pending.pool : pool,
    poolQueued: pending?.pool !== undefined,
    // The Server reports what it enforces; while automatic, that is the automatic value.
    automatic: machine.buildConcurrency === null ? machine.effectiveBuildConcurrency : null,
    request,
  };
}
