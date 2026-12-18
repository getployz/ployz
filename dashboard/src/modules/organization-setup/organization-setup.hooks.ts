import { createOptimisticAction, useLiveSuspenseQuery } from "@tanstack/react-db";
import { toast } from "sonner";
import { getOrganizationSetupCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { useOrganizationContext } from "#/collections/use-organization-context";
import { toErrorMessage } from "#/lib/error-message";
import { type TrafficPlan, trafficPlanOf } from "./organization-setup";
import { chooseTrafficServerFn } from "./organization-setup.functions";

/** The traffic plan as a component reads and changes it, so a test can hand it one. */
export type TrafficPlanControl = {
  readonly plan: TrafficPlan | null;
  readonly choose: (plan: TrafficPlan) => Promise<void>;
};

/** The Organization's traffic plan, and a choice that shows at once and rolls back on a refusal, which it toasts. */
export function useTrafficPlan(organizationSlug: string): TrafficPlanControl {
  const scope = useCollectionScope();
  const collection = getOrganizationSetupCollection(organizationSlug, scope);
  const { data: rows } = useLiveSuspenseQuery(collection);
  const { organizationId } = useOrganizationContext();
  const row = rows[0];
  const choose = createOptimisticAction<TrafficPlan>({
    onMutate: (plan) => {
      const values = { traffic: plan.kind, tunnelZone: plan.kind === "tunnel" ? plan.zone : null };
      if (collection.has(organizationId)) collection.update(organizationId, (draft) => { Object.assign(draft, values); });
      else collection.insert({ id: organizationId, completed: false, ...values });
    },
    mutationFn: (plan) => chooseTrafficServerFn({ data: { organizationSlug, plan } }).then((saved) => collection.utils.writeUpsert(saved)),
  });
  return {
    plan: trafficPlanOf(row),
    choose: async (plan) => {
      try {
        await choose(plan).when("settled");
      } catch (error) {
        toast.error(toErrorMessage(error, "Couldn't save how visitors reach your apps."));
        throw error;
      }
    },
  };
}
