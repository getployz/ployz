import { createOptimisticAction, useLiveSuspenseQuery } from "@tanstack/react-db";
import { toast } from "sonner";
import { getOrganizationSetupCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { useOrganizationContext } from "#/collections/use-organization-context";
import { toErrorMessage } from "#/lib/error-message";
import { forgetCloudflare, holdCloudflare } from "#/modules/ingress/cloudflare-setup";
import { type TrafficPlan, trafficPlanOf } from "./organization-setup";
import { checkCloudflareServerFn } from "#/modules/ingress/doors.functions";
import { chooseTrafficServerFn } from "./organization-setup.functions";

/** The traffic plan as a component reads and changes it, so a test can hand it one. */
export type TrafficPlanControl = {
  readonly plan: TrafficPlan | null;
  readonly choose: (plan: TrafficPlan, token?: string) => Promise<void>;
  /** Checks the token can set the tunnel up on `zone`, then saves the plan, the token held in this tab for the first Server. */
  readonly chooseTunnel: (choice: { readonly token: string; readonly zone: string }) => Promise<void>;
};

/**
 * The Organization's traffic plan, and a choice that shows at once and rolls back on a refusal: `choose` toasts it, and
 * `chooseTunnel` leaves it to the Cloudflare dialog that asked.
 * A tunnel's token never leaves this tab: it is held until the first Server joins, which runs the tunnel's setup.
 */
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
  /** Resolves once Cloud saved it, so an install line minted after founds with it. */
  const save = async (plan: TrafficPlan, token?: string) => {
    if (plan.kind === "tunnel" && token !== undefined) holdCloudflare(organizationSlug, { kind: "waiting", token, zone: plan.zone });
    if (plan.kind === "public") forgetCloudflare(organizationSlug);
    await choose(plan).when("settled");
  };
  return {
    plan: trafficPlanOf(row),
    choose: async (plan, token) => {
      try {
        await save(plan, token);
      } catch (error) {
        toast.error(toErrorMessage(error, "Couldn't save how visitors reach your apps."));
        throw error;
      }
    },
    chooseTunnel: async ({ token, zone }) => {
      const checked = await checkCloudflareServerFn({ data: { organizationSlug, token, zone } });
      await save({ kind: "tunnel", zone: checked.zone }, token);
    },
  };
}
