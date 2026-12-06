import { Suspense, useState } from "react";
import { useLoaderData, useParams } from "@tanstack/react-router";
import type { EnvironmentListing, EnvironmentRef } from "@ployz/sdk";
import { ChevronDownIcon, GitBranchIcon } from "lucide-react";
import { Button } from "#/components/ui/button";
import { ButtonGroup } from "#/components/ui/button-group";
import { Spinner } from "#/components/ui/spinner";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { useStoreBusy } from "#/modules/config-store/store-pending";
import { syncButtonLabel, syncPlaces } from "#/modules/config-store/store-sync";
import { environmentsQuery, requireView, useStoreView } from "#/modules/config-store/store-view.queries";
import { removalDeployment } from "#/modules/config-store/store-workspace";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { admitDeploy } from "#/modules/config-store/admit-deploy";
import { useDeployTap } from "#/modules/deploy-approval/deploy-sheet";
import { SyncDialog } from "./SyncDialog";
import { useStoreShutDown } from "./shut-down";

/**
 * Sync, at the canvas's top right: it opens "Sync from", which brings a picked Environment's changes into this one,
 * starting from the Environment it was copied from while that is still there. On a PR Environment, ▾ shuts it down
 * until the next push, or deploys it again once it is Off.
 */
export function SyncButton() {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const { store } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const environments = requireView(useStoreView(params.organizationSlug, environmentsQuery(params.projectSlug))).environments;
  const [open, setOpen] = useState(false);
  const syncing = useStoreBusy(params.organizationSlug, store).has("syncing");
  const me = environments.find((environment) => environment.name === params.environmentSlug);
  const places = syncPlaces(environments, params.environmentSlug);
  const [first] = places;
  const pullRequest = me?.pull_request !== undefined;
  if (first === undefined && !pullRequest) return null;
  const label = syncButtonLabel(pullRequest, me?.removal ?? null);
  const button = (
    <Button variant="outline" className={pullRequest ? undefined : "pointer-events-auto"} disabled={syncing || first === undefined}
      onClick={() => setOpen(true)}>
      {syncing ? <><Spinner data-icon="inline-start" />Syncing…</> : <><GitBranchIcon data-icon="inline-start" />{label}</>}
    </Button>
  );
  return (
    <>
      {pullRequest && me ? (
        <ButtonGroup className="pointer-events-auto">
          {button}
          <PrEnvironmentMenu organizationSlug={params.organizationSlug} store={store} environment={me} />
        </ButtonGroup>
      ) : button}
      {open && first !== undefined ? (
        <Suspense fallback={null}>
          <SyncDialog organizationSlug={params.organizationSlug} into={store} from={first} places={places} onClose={() => setOpen(false)} />
        </Suspense>
      ) : null}
    </>
  );
}

/** A PR Environment's ▾: Off until the next push, and a Deploy brings it back before that. */
function PrEnvironmentMenu({ organizationSlug, store, environment }: {
  organizationSlug: string; store: EnvironmentRef; environment: EnvironmentListing;
}) {
  const shutting = useStoreShutDown(organizationSlug, store);
  const tap = useDeployTap(organizationSlug);
  const deployment = removalDeployment(environment);
  const off = deployment?.status === "applied" && !deployment.in_flight;
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger render={<Button variant="outline" size="icon" aria-label="More sync actions" disabled={tap.preparing} />}>
          {tap.preparing ? <Spinner /> : <ChevronDownIcon />}
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-auto min-w-56">
          {off ? (
            // The writer or the sheet said why one wasn't sent.
            <DropdownMenuItem onClick={() => { tap.admit(admitDeploy(store, crypto.randomUUID())).catch(() => {}); }}>
              Deploy {environment.name}
            </DropdownMenuItem>
          ) : (
            <DropdownMenuItem disabled={deployment?.in_flight === true} onClick={() => void shutting.start()}>
              Shut down until the next push
            </DropdownMenuItem>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
      {shutting.dialog}
      {tap.sheet}
    </>
  );
}
