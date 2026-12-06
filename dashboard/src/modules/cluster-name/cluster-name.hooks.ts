import { useEffect, useRef, useState } from "react";
import { createOptimisticAction, useLiveSuspenseQuery } from "@tanstack/react-db";
import { useOrganizationContext } from "#/collections/use-organization-context";
import { toast } from "sonner";
import { getClusterNameCollection, getOrganizationEnrollmentCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { organizationEnrollmentStatus } from "#/modules/machines/enrollment";
import { needsAttention } from "#/modules/machines/server-status";
import { useServerList } from "#/modules/machines/use-servers";
import { type ClusterNameView, type ClusterServers, clusterNameView } from "./cluster-name";
import { renameClusterServerFn } from "./cluster-name.functions";

export type ClusterNameControl = ReturnType<typeof useClusterName>;

const CORROSION_REFRESH_INTERVAL_MS = 30_000;

/** The Organization's Cluster Name. A rename shows at once, saves in the background, and rolls back with a toast. */
export function useClusterName(organizationSlug: string) {
  const scope = useCollectionScope();
  const collection = getClusterNameCollection(organizationSlug, scope);
  const { data: rows } = useLiveSuspenseQuery(collection);
  const { data: enrollment } = useLiveSuspenseQuery(getOrganizationEnrollmentCollection(organizationSlug, scope));
  const { organizationId } = useOrganizationContext();
  const servers = useServerList(organizationSlug);
  const online: ClusterServers = servers.state === "loading" || servers.servers.some(({ status }) => !needsAttention(status)) ? "online" : "offline";
  const view = useApplyingUntilDnsRefresh(clusterNameView(rows[0], organizationSlug, organizationEnrollmentStatus(enrollment[0]) === "ready" ? online : "unfounded"));
  const rename = createOptimisticAction<string>({
    onMutate: (name) => {
      if (collection.has(organizationId)) collection.update(organizationId, (row) => { Object.assign(row, { name, refusal: null }); });
      else collection.insert({ id: organizationId, name, appliedName: null, refusal: null });
    },
    mutationFn: (name) => renameClusterServerFn({ data: { organizationSlug, name } })
      .then((row) => collection.utils.writeUpsert(row)),
  });
  return {
    view,
    rename: (name: string) => {
      rename(name).when("settled").catch(() => toast.error("Couldn't rename the cluster."));
    },
  };
}

function useApplyingUntilDnsRefresh(view: ClusterNameView): ClusterNameView {
  const [settling, setSettling] = useState(false);
  const was = useRef(view.state);
  useEffect(() => {
    const confirmed = was.current === "applying" && view.state === "current";
    was.current = view.state;
    if (!confirmed) return;
    setSettling(true);
    const timer = setTimeout(() => setSettling(false), CORROSION_REFRESH_INTERVAL_MS);
    return () => {
      clearTimeout(timer);
      setSettling(false);
    };
  }, [view.state]);
  return settling && view.state === "current" ? { ...view, state: "applying" } : view;
}
