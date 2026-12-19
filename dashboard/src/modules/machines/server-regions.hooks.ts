import { useEffect, useState } from "react";
import { toast } from "sonner";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";

/** A new Environment takes the first Server's region. Without a current observation, there is none to take. */
export function useNewEnvironmentRegion(organizationSlug: string) {
  const { status, machines } = useRuntimeLens(organizationSlug);
  return {
    settled: status !== "connecting",
    async resolveRegion() {
      if (status !== "observed") return null;
      const { firstServerRegion } = await import("./server-region-rules");
      return firstServerRegion(machines);
    },
  };
}

function useRegionRules() {
  const [rules, setRules] = useState<typeof import("./server-region-rules")>();
  useEffect(() => {
    let active = true;
    void import("./server-region-rules").then(setRules, () => {
      if (active) toast.error("Couldn’t load region choices. Reload to try again.", { id: "region-choices" });
    });
    return () => { active = false; };
  }, []);
  return rules;
}

/** The regions the Servers' `region` labels name, each by its key: a region is its label. */
export function useMachineRegions(_organizationSlug: string, machines: readonly { readonly region: string | null }[]) {
  const rules = useRegionRules();
  const labels = rules?.regionLabels(machines);
  return { labels, regions: labels?.map((key) => ({ key, name: key })) };
}
