import { Suspense, useState } from "react";
import { useLoaderData, useParams } from "@tanstack/react-router";
import type { BranchView, EnvironmentListing, EnvironmentRef } from "@ployz/sdk";
import { ChevronDownIcon, GitBranchIcon } from "lucide-react";
import { DeletionDialog } from "#/components/deletion-dialog";
import { type DeletionItem } from "#/modules/config-store/deletion";
import { Button } from "#/components/ui/button";
import { ButtonGroup } from "#/components/ui/button-group";
import { Spinner } from "#/components/ui/spinner";
import {
  DropdownMenu, DropdownMenuCheckboxItem, DropdownMenuContent, DropdownMenuGroup, DropdownMenuItem,
  DropdownMenuSeparator, DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { useCommitHold } from "#/components/store-write/use-commit-hold";
import { plural } from "#/lib/plural";
import { useStoreBusy } from "#/modules/config-store/store-pending";
import { closesIn, syncButtonState } from "#/modules/config-store/store-sync";
import {
  branchQuery, environmentsQuery, fetchStoreView, requireView, servicesQuery, syncQuery,
  useCachedStoreView, useStoreViews, volumesQuery,
} from "#/modules/config-store/store-view.queries";
import { removalDeployment, storeEnvironmentTree } from "#/modules/config-store/store-workspace";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { ENVIRONMENT_ROUTE_FROM, type EnvironmentRouteParams } from "#/lib/environment-routes";
import { useStoreBranchClose } from "./branch-close";
import { SyncDialog } from "./SyncDialog";
import { admitDeploy } from "#/modules/config-store/admit-deploy";
import { useDeployTap } from "#/modules/deploy-approval/deploy-sheet";

/**
 * Sync, at the canvas's top right: it opens "Sync from", which brings a picked Environment's changes into this one. On a
 * Branch it says what a Sync from its Parent brings in and picks the Parent first, and ▾ holds Keep, Shut down and Close.
 */
export function SyncButton() {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const { store } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const [branch, listing] = useStoreViews(params.organizationSlug, [branchQuery(store), environmentsQuery(params.projectSlug)] as const);
  const environments = requireView(listing).environments;
  if (!branch.ok) return <RootSync params={params} store={store} environments={environments} />;
  return <BranchSync params={params} store={store} branch={branch.value} environments={environments} />;
}

/** Every other Environment of the Project, in tree order: where a Sync into `name` can come from. */
function placesFrom(environments: readonly EnvironmentListing[], name: string) {
  return storeEnvironmentTree(environments).map(({ environment }) => environment.name).filter((other) => other !== name);
}

/** An Environment that isn't a Branch: Sync alone, with no ▾, from the first other place. */
function RootSync({ params, store, environments }: {
  params: EnvironmentRouteParams; store: EnvironmentRef; environments: readonly EnvironmentListing[];
}) {
  const [open, setOpen] = useState(false);
  const places = placesFrom(environments, store.environment ?? "");
  const syncing = useStoreBusy(params.organizationSlug, store).has("syncing");
  const [first] = places;
  if (first === undefined) return null;
  return (
    <>
      <Button variant="outline" className="pointer-events-auto" disabled={syncing} onClick={() => setOpen(true)}>
        {syncing ? <><Spinner data-icon="inline-start" />Syncing…</> : <><GitBranchIcon data-icon="inline-start" />Sync</>}
      </Button>
      {open ? (
        <Suspense fallback={null}>
          <SyncDialog organizationSlug={params.organizationSlug} into={store} from={first} places={places} onClose={() => setOpen(false)} />
        </Suspense>
      ) : null}
    </>
  );
}

function BranchSync({ params, store, branch, environments }: {
  params: EnvironmentRouteParams; store: EnvironmentRef; branch: BranchView; environments: readonly EnvironmentListing[];
}) {
  const writer = useStoreWriter(params.organizationSlug);
  const scope = useCollectionScope();
  const closing = useStoreBranchClose(params, store, branch);
  const [open, setOpen] = useState(false);
  const [asking, setAsking] = useState(false);
  const name = branch.environment.name;
  const me = environments.find((environment) => environment.name === name);
  const removal = me?.removal ?? null;
  const deployment = me ? removalDeployment(me) : null;
  const closed = deployment?.in_flight === true;
  // Its main half syncs from the Parent; its read warms the dialog.
  const fromParent = useCachedStoreView(params.organizationSlug, syncQuery({ project: store.project, environment: branch.parent }, name));
  const state = syncButtonState(branch, removal, fromParent?.ok ? fromParent.value.rows.length : null);
  // The Store closes a Branch only once its own Branches are gone.
  const children = environments.filter((environment) => environment.parent === name).map((environment) => environment.name);
  const shuttable = branch.pull_request !== null;
  const [kept, holdKept] = useCommitHold(branch.kept);
  const syncing = useStoreBusy(params.organizationSlug, store).has("syncing");

  const tap = useDeployTap(params.organizationSlug);
  function deployAgain() {
    // The writer or the sheet said why one wasn't sent.
    tap.admit(admitDeploy(store, crypto.randomUUID())).catch(() => {});
  }

  return (
    <>
      <ButtonGroup className="pointer-events-auto">
        <Button variant="outline" aria-label={state.count === null ? state.label : `${state.label} · ${state.count}`}
          disabled={syncing} onClick={() => setOpen(true)}>
          {syncing ? <><Spinner data-icon="inline-start" />Syncing…</> : <>
            <GitBranchIcon data-icon="inline-start" />
            {state.label}
            {state.count === null ? null : <span className="text-muted-foreground tabular-nums">{state.count}</span>}
          </>}
        </Button>
        <DropdownMenu>
          <DropdownMenuTrigger render={<Button variant="outline" size="icon" aria-label="More sync actions" />}>
            <ChevronDownIcon />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-auto min-w-56">
            <DropdownMenuGroup>
              <DropdownMenuCheckboxItem checked={kept}
                onCheckedChange={(to) => holdKept(to, writer.commit({ command: "keep_branch", environment: store, kept: to }))}>
                Keep {name}
                {/* Kept, it never closes for sitting idle. */}
                {kept || branch.closes_at === null ? null : <span className="ml-auto pl-4 text-muted-foreground">{closesIn(branch.closes_at)}</span>}
              </DropdownMenuCheckboxItem>
              {/* Off until the next push; one shut down comes back with a Deploy before that. */}
              {shuttable && deployment?.status === "applied" && !deployment.in_flight ? (
                <DropdownMenuItem onClick={deployAgain}>Deploy {name}</DropdownMenuItem>
              ) : shuttable ? (
                <DropdownMenuItem disabled={closed} onClick={() => void closing.start(true)}>
                  Shut down until the next push
                </DropdownMenuItem>
              ) : null}
            </DropdownMenuGroup>
            <DropdownMenuSeparator />
            <DropdownMenuGroup>
              <DropdownMenuItem variant="destructive" disabled={Boolean(me?.default) || closed || children.length > 0}
                title={me?.default ? `${name} is the project's default` : children.length ? `Close its branches first: ${children.join(", ")}` : undefined}
                onClick={() => setAsking(true)}>
                Close {name}…
              </DropdownMenuItem>
            </DropdownMenuGroup>
          </DropdownMenuContent>
        </DropdownMenu>
      </ButtonGroup>
      {open ? (
        <Suspense fallback={null}>
          <SyncDialog organizationSlug={params.organizationSlug} into={store} from={state.from} places={placesFrom(environments, name)}
            onClose={() => setOpen(false)} />
        </Suspense>
      ) : null}
      {closing.dialog}
      {/* Everything that goes, by name, and the user types where: a closed Branch doesn't come back. */}
      <DeletionDialog open={asking} onOpenChange={setAsking} title={`Close ${name}?`} place={`${params.projectSlug}/${name}`}
        sentence={branch.to_parent ? () => <>
          <span className="text-destructive">{plural(branch.to_parent, "change")} not synced to {branch.parent}</span> go with it, and:
        </> : undefined}
        confirmLabel="Close branch" callbacks={{
          load: async () => {
            const [services, volumes] = await Promise.all([fetchStoreView(params.organizationSlug, scope, servicesQuery(store)),
              fetchStoreView(params.organizationSlug, scope, volumesQuery(store))]);
            const items: DeletionItem[] = [
              ...services.services.map((service): DeletionItem => ({ kind: "service", name: service.name })),
              ...volumes.volumes.map((volume): DeletionItem => ({ kind: "volume", name: volume.name })),
            ];
            return { items, evidence: null };
          },
          confirm: async () => { setAsking(false); await closing.start(false); },
        }} />
    {tap.sheet}
    </>
  );
}
