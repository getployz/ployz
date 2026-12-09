import { refusalFor } from "#/modules/organization/permissions";
import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { createOptimisticAction, useLiveSuspenseQuery } from "@tanstack/react-db";
import { useOrganizationContext } from "#/collections/use-organization-context";
import { toast } from "sonner";
import { getServerUpgradeSettingsCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { type ReleaseChannel, serverUpgradeSettings } from "./server-upgrade";
import { refreshServerUpgrades } from "./server-upgrade.queries";
import {
  requestServerUpgradeServerFn,
  setServerUpgradeSettingsServerFn,
} from "./server-upgrade.functions";

export const UPGRADE_REFUSED = refusalFor("servers:operate", "upgrade servers");

/**
 * Upgrade one Server, or every Server behind when `server` is null. Cloud records the attempts before it answers, so
 * `pending` holds only until the page shows them; a refusal (offline, unreachable) toasts its reason.
 */
export function useRequestUpgrade(
  organizationSlug: string,
  server: { readonly id: string; readonly name: string } | null,
) {
  const queryClient = useQueryClient();
  const [pending, setPending] = useState(false);
  const upgrade = () => {
    setPending(true);
    requestServerUpgradeServerFn({ data: { organizationSlug, machineId: server?.id ?? null } })
      .then(async (answer) => {
        if (!answer.ok) toast.error(answer.refusal.message);
        await refreshServerUpgrades(queryClient);
      })
      .catch(() => toast.error(server === null ? "Could not upgrade your servers" : `Could not upgrade ${server.name}`))
      .finally(() => setPending(false));
  };
  return { pending, upgrade };
}

/** The clock, ticking while an attempt runs: one reads as unknown once it outlives the observation limit. */
export function useNow(running: boolean) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!running) return;
    const timer = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(timer);
  }, [running]);
  return now;
}

type Change = { readonly automatic: boolean } | { readonly channel: ReleaseChannel };

/**
 * The Organization's Server upgrade settings: "Upgrade automatically" and its Release Channel. A change shows at once,
 * saves in the background, and rolls back with a toast.
 */
export function useServerUpgradeSettings(organizationSlug: string) {
  const collection = getServerUpgradeSettingsCollection(organizationSlug, useCollectionScope());
  const { data: rows } = useLiveSuspenseQuery(collection);
  const { organizationId } = useOrganizationContext();
  const settings = serverUpgradeSettings(rows);
  const set = createOptimisticAction<Change>({
    onMutate: (change) => {
      if (collection.has(organizationId)) collection.update(organizationId, (row) => { Object.assign(row, change); });
      else collection.insert({ id: organizationId, ...settings, ...change });
    },
    mutationFn: (change) => setServerUpgradeSettingsServerFn({ data: { organizationSlug, ...change } })
      .then((row) => collection.utils.writeUpsert(row)),
  });
  const save = (change: Change, failure: string) => {
    set(change).when("settled").catch(() => toast.error(failure));
  };
  return {
    ...settings,
    setAutomatic: (automatic: boolean) => save({ automatic }, "Could not change automatic upgrades"),
    setChannel: (channel: ReleaseChannel) => save({ channel }, "Could not change releases"),
  };
}
