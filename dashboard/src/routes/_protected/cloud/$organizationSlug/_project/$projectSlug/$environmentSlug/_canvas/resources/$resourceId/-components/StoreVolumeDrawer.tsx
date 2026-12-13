import { DEFAULT_REGION } from "#/modules/machines/server-regions";
import { StoreVolumeMounts } from "./StoreMounts";
import { useMemo, type ReactNode } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Schema } from "effect";
import { useLoaderData, useNavigate, useSearch } from "@tanstack/react-router";
import { Trash2Icon } from "lucide-react";
import type { DiffView, EnvironmentRef, EnvironmentView, MachineId, ServiceListing, VolumeListing } from "@ployz/sdk";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { Empty, EmptyDescription } from "#/components/ui/empty";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { canvasQuery, requireView, useStoreView } from "#/modules/config-store/store-view.queries";
import { showRefusalInline, useStoreWriter } from "#/modules/config-store/store-write";
import { DEFAULT_VOLUME_GB, effectiveVolumes, gigabytes, volumeStorage, volumeStorageText } from "#/modules/config-store/store-volumes";
import { CanvasInspectorHeader } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorHeader";
import { mountSplitter } from "#/modules/config-store/deploy-waits";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { InfoHint } from "#/components/info-hint";
import { Switch } from "#/components/ui/switch";
import { useCommitHold } from "#/components/store-write/use-commit-hold";
import { CommitRefusal, CommitSwitchRow } from "#/components/settings/commit-switch-row";
import { settingRowsByService } from "#/modules/config-store/store-services";
import { SHARED_VOLUME_WHY } from "#/modules/volume-placement/volume-placement";
import { SettingsEmpty } from "#/components/settings/settings-list";
import { SettingsDanger, SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { useVolumeStorageHolders } from "./volume-storage-holders";
import { Badge } from "#/components/ui/badge";
import { rustMachineIdSchema } from "#/lib/schema";
import { cn } from "#/lib/utils";
import type { FailoverChoice, ListedSnapshot, Places, RestoreStaged } from "@ployz/sdk";
import { restoreVolumeCommand, stageMoveCommand } from "#/modules/volumes/move";
import { notInUseOn, recoveryService, size, unprotected, usedText } from "#/modules/volumes/places";
import { useDeployTap } from "#/modules/deploy-approval/deploy-sheet";
import { admitDeploy } from "#/modules/config-store/admit-deploy";
import { snapshotsQuery, useRestoreRun, useVolumeActions, useVolumePlaces } from "#/modules/volumes/volumes.queries";
import { useMemberGate } from "#/modules/organization/members.queries";
import { refusalFor } from "#/modules/organization/permissions";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import { approvedRestore, undoRestoreCommand } from "#/modules/volumes/restore";
import { VolumeRestore } from "./VolumeRestore";
import { type MoveChoice, VolumeMove } from "./VolumeMove";
import { VolumeMirrors, type VolumeServer } from "./VolumeMirrors";
import { VolumeSnapshots } from "./VolumeSnapshots";
import { VolumeBackups } from "./VolumeBackups";
import { volumeBackupsQuery } from "#/modules/backups/backups.queries";
import { VolumeRecovery } from "./VolumeRecovery";
import { StoreVolumeSize } from "./StoreVolumeSize";
import { useStagedPlacements } from "#/modules/volume-placement/volume-placement.hooks";
import { VOLUME_PAGES, volumePageSchema } from "./volume-pages";
import { ServiceSettingInput } from "#/components/settings/ServiceSettingInput";
import { CanvasInspectorNotFound, CanvasInspectorPending } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorRouteStates";
import { useStorePendingName, useStorePendingNodes } from "#/modules/config-store/store-pending";
import { CanvasInspectorNameEditor } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorNameEditor";
import { changedProps } from "#/modules/config-store/store-services";
import { useStoreChangeActions } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/canvas/useStoreChangeActions";
import { deploymentDestination } from "#/modules/config-store/deployments/run-search";
import { ENVIRONMENT_INDEX_ROUTE_TO, ENVIRONMENT_RESOURCE_ROUTE_TO, ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { volumeNodePath } from "#/modules/config-store/setting-paths";

type StoreVolume = { organizationSlug: string; environment: EnvironmentRef; volume: VolumeListing };

const RESOURCE_ROUTE_FROM = "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/resources/$resourceId";

type VolumeResourceRouteParams = { organizationSlug: string; projectSlug: string; environmentSlug: string; resourceId: string };

/**
 * A Volume in the Config Store, in two tabs. Copies: the live one and every place it survives a dead Server, with a
 * mirror opening in detail at its own address. Settings: its space, who mounts it, and its removal. Every edit is staged
 * like any other change, except deleting an old copy, which runs at once after a confirm.
 */
export function StoreVolumeDrawer({ params, volumeId = params.resourceId, copy = null }: {
  params: VolumeResourceRouteParams;
  volumeId?: string;
  /** The mirror open in detail, from its own resource address. */
  copy?: MachineId | null;
}) {
  const { store } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const { organizationSlug } = params;
  const canvas = requireView(useStoreView(organizationSlug, canvasQuery(store)));
  const listings = canvas.volumes.volumes;
  const services = canvas.services.services;
  const settings = canvas.settings;
  const volumes = effectiveVolumes(listings, services, settings);
  const volume = volumes.find((candidate) => candidate.id === volumeId);
  const arriving = useStorePendingNodes(organizationSlug, store).arriving.some((ghost) => ghost.id === volumeId);
  // A stale link, or removed while open (a new Volume's removal, or from the CLI). Any resource id that isn't a Config
  // lands here, a deleted Config's too, so only a mirror's own address is known to be a Volume.
  if (!volume) return arriving ? <CanvasInspectorPending /> : <CanvasInspectorNotFound noun={copy === null ? "Resource" : "Volume"} />;
  return <VolumeDrawer params={params} environment={store} volume={volume} volumes={volumes} services={services}
    settings={settings} diff={canvas.diff} copy={copy} />;
}

function VolumeDrawer({ params, environment, volume, volumes, services, settings, diff, copy }: {
  params: VolumeResourceRouteParams;
  environment: EnvironmentRef;
  volume: VolumeListing;
  volumes: readonly VolumeListing[];
  services: readonly ServiceListing[];
  settings: EnvironmentView;
  diff: DiffView;
  copy: MachineId | null;
}) {
  const { organizationSlug } = params;
  const { tab } = useSearch({ from: RESOURCE_ROUTE_FROM });
  const navigate = useNavigate({ from: ENVIRONMENT_RESOURCE_ROUTE_TO });
  const writer = useStoreWriter(organizationSlug);
  const page = copy !== null || !Schema.is(volumePageSchema)(tab) ? "mirrors" : tab;
  // Staged counts count: a shared volume warns before the Deploy that would share it.
  const explicitByService = settingRowsByService(settings);
  const replicasOf = (service: string) => { const row = explicitByService.get(service)?.get("replicas"); return row?.value ?? row?.default ?? 1; };
  const { machines, volumeCopies, offline } = useRuntimeLens(organizationSlug);
  const split = useMemo(
    () => page !== "settings"
      ? () => null
      : mountSplitter(volume, {
        home: settings.region ?? DEFAULT_REGION,
        copies: volumeCopies,
        servers: machines,
        services: services.map(({ name }) => {
          const row = explicitByService.get(name)?.get("replicas");
          return { name, replicas: row?.value ?? row?.default ?? 1 };
        }),
      }),
    [page, volume, settings, explicitByService, volumeCopies, machines, services],
  );
  const state: StoreVolume = { organizationSlug, environment, volume };
  const removing = volume.change === "delete";
  const shownName = useStorePendingName(organizationSlug, environment, "volume", volume.name);
  const renamed = diff.changes.find((change) => change.type === "volume" && change.id === volume.id)
    ?.settings.find((row) => row.path === "name" || row.path.endsWith(".name"));
  const nameSchema = Schema.String.check(Schema.makeFilter<string>((name) =>
    volumes.some((other) => other.id !== volume.id && other.name === name) ? `A volume here is already named ${name}.` : undefined));
  const managed = volume.deployed && volume.storage.kind === "provisioned" && !removing;
  const places = useVolumePlaces(organizationSlug, environment, volume.id);
  const where = places.status === "read" ? places.places : null;
  const home = where?.machine ?? null;
  const actions = useVolumeActions(organizationSlug, environment, volume.id);
  const restoreRun = useRestoreRun(organizationSlug, environment);
  const tap = useDeployTap(organizationSlug);
  async function deployAfter(service: string) {
    const id = crypto.randomUUID();
    const started = await tap.admit(admitDeploy(environment, id, { services: [service] })).then(() => true, () => false);
    if (started) void navigate(deploymentDestination(params, id));
  }
  const queryClient = useQueryClient();
  const owner = useSessionOwner(organizationSlug);
  const operateGate = useMemberGate(organizationSlug, "servers:operate", refusalFor("servers:operate"));
  const refreshGate = useMemberGate(organizationSlug, "services:control", refusalFor("services:control"));
  const removeMirrorGate = useMemberGate(organizationSlug, "volumes:delete-copy", refusalFor("volumes:delete-copy"));
  const backups = useQuery({ ...volumeBackupsQuery(organizationSlug, environment, volume.id), enabled: managed && page === "backups" });
  const backedUp = backups.data?.state === "ready" && backups.data.backups.length > 0;
  const snapshots = useQuery({ ...snapshotsQuery(organizationSlug, environment, volume.id, home ?? ""), enabled: managed && page === "snapshots" && home !== null });
  const storageServers = machines.filter((machine) => machine.storage === "ready" || machine.storage === "pool")
    .map((machine): VolumeServer => ({ id: Schema.decodeUnknownSync(rustMachineIdSchema)(machine.id), name: machine.name, offline: offline.has(machine.id) }));
  const moveServers = storageServers.filter((server) => machines.some((machine) => machine.id === server.id && machine.acceptsServices));
  const mover = volume.mounts.length === 1 && !volume.shared_writes ? volume.mounts[0]?.service ?? null : null;

  async function move(choice: MoveChoice) {
    await writer.commit(stageMoveCommand({ environment, service: choice.service, volume, volumes, to: choice.to.id,
      maxDowntimeSecs: choice.maxDowntimeSecs, keepMirror: choice.keepMirror }));
    void navigate({ to: ENVIRONMENT_INDEX_ROUTE_TO, params, search: (prev) => prev, resetScroll: false });
  }

  async function restore(snapshot: ListedSnapshot, keepAsNew: boolean) {
    if (home === null) throw new Error("Waiting for your servers.");
    const staged = await writer.commit(restoreVolumeCommand({ environment, volume, at: snapshot.created_unix_seconds, keepAsNew }));
    if (staged.written !== "restored") throw new Error("The restore wasn't staged. Try again.");
    const terms = {
      namespace: staged.namespace, machine: home, source: staged.source, into: staged.into, birth: staged.birth,
      point: { guid: snapshot.guid, takenAtSeconds: snapshot.created_unix_seconds }, sourceBirth: staged.source_birth ?? null,
    };
    const approved = await approvedRestore(queryClient, organizationSlug, owner, terms).catch(async (error: Error) => {
      await undoRestore(staged);
      throw error;
    });
    restoreRun.mutate({ volumeId: staged.volume.id, terms, step: approved.approval, expiresAt: approved.expiresAt });
    void navigate({ to: ENVIRONMENT_INDEX_ROUTE_TO, params, search: (prev) => prev, resetScroll: false });
  }

  const undoRestore = (staged: RestoreStaged) => writer.commit(undoRestoreCommand(environment, staged, volume.name)).then(() => undefined, () => undefined);

  async function stageFailover(choice: FailoverChoice): Promise<RestoreStaged> {
    const staged = await writer.commit(restoreVolumeCommand({ environment, volume, at: Math.floor(choice.taken_at / 1000), keepAsNew: false }));
    if (staged.written !== "restored") throw new Error("The restore wasn't staged. Try again.");
    const { written: _, ...restore } = staged;
    return restore;
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <CanvasInspectorHeader params={params}
        actions={managed && home !== null && where !== null
          ? <VolumeMove key={volume.id} service={mover} home={home} homeName={where.server ?? home} servers={moveServers} mirrors={where.mirrors} onMove={move} />
          : null}>
        {removing ? <p className="truncate font-semibold">{volume.name}</p> : (
          <div className="min-w-0"><CanvasInspectorNameEditor key={volume.id} value={shownName} schema={nameSchema} editTitle="Edit volume name"
            editDescription="Rename this volume. Its data and mounts stay." placeholder="Volume name"
            {...changedProps(renamed)}
            onRename={(name) => writer.commit({ command: "rename_volume", environment, volume: volume.name, name })} /></div>
        )}
        {managed ? <VolumeSubtitle where={where} sharedWrites={volume.shared_writes} backedUp={backedUp} /> : null}
      </CanvasInspectorHeader>
      <div className="flex min-h-0 flex-1 flex-col px-4 pb-4">
        <Tabs value={page}
          onValueChange={(value) => {
            if (!Schema.is(volumePageSchema)(value)) return;
            if (copy !== null) void navigate({ params: { ...params, resourceId: volume.id }, search: (prev) => ({ ...prev, tab: value }), resetScroll: false });
            else void navigate({ search: (prev) => ({ ...prev, tab: value }), replace: true, resetScroll: false });
          }}
          className="flex min-h-0 flex-1 flex-col overflow-visible sm:overflow-clip">
          <TabsList variant="line" className="-mx-4 max-w-none shrink-0 overflow-x-auto sm:mx-0 sm:max-w-full">
            {VOLUME_PAGES.map((page) => <TabsTrigger key={page.id} value={page.id}>{page.label}</TabsTrigger>)}
          </TabsList>
          <TabsContent value="mirrors" className="mt-3 min-h-0 flex-1 overflow-clip">
            <TabBody>
              <VolumeRestore key={`restore:${volume.id}`} organizationSlug={organizationSlug} environment={environment} volume={volume} volumes={volumes} gate={operateGate} />
              {managed && where !== null ? <VolumeRecovery key={`recovery:${volume.id}`} organizationSlug={organizationSlug} environment={environment} volumeId={volume.id} places={where}
                servers={storageServers} stage={stageFailover} unstage={undoRestore} gate={operateGate} volumeName={volume.name} service={recoveryService(volume, volumes)} deploy={deployAfter}
                place={`${diff.environment.project}/${diff.environment.name}`} /> : null}
              {managed ? <VolumeMirrors key={`mirrors:${volume.id}`} organizationSlug={organizationSlug} volumeName={volume.name} places={places} servers={storageServers}
                addMirror={{ run: (to) => actions.addMirror.mutateAsync(to).then(() => undefined), pending: actions.addMirror.isPending }}
                refresh={{ run: (writer, mirror) => actions.refreshMirror.mutateAsync({ writer, mirror }),
                  pending: actions.refreshMirror.isPending, gate: refreshGate }}
                removeGate={removeMirrorGate}
                removeMirror={{
                  approve: actions.approveMirrorRemoval,
                  send: (mirror, approval) => actions.removeMirror.mutateAsync({ mirror, approval }).then(() => undefined),
                }} />
                : <Unmanaged removing={removing} deployed={volume.deployed} />}
            </TabBody>
          </TabsContent>
          <TabsContent value="snapshots" className="mt-3 min-h-0 flex-1 overflow-clip">
            <TabBody>
              {managed ? <VolumeSnapshots key={volume.id} organizationSlug={organizationSlug} volumeName={volume.name} restore={restore} restoreGate={operateGate} service={volume.mounts.length === 1 ? volume.mounts[0]?.service ?? null : null}
                sharedWrites={volume.shared_writes} snapshots={home === null ? (places.status === "loading" ? undefined : null) : snapshots.data}
                take={home === null ? null : {
                  run: () => actions.takeSnapshot.mutateAsync({ server: home, request: crypto.randomUUID().replaceAll("-", "") }).then(() => undefined),
                  pending: actions.takeSnapshot.isPending,
                }} />
                : <Unmanaged removing={removing} deployed={volume.deployed} />}
            </TabBody>
          </TabsContent>
          <TabsContent value="backups" className="mt-3 min-h-0 flex-1 overflow-clip">
            <TabBody>
              {managed ? <VolumeBackups key={volume.id} organizationSlug={organizationSlug} environment={environment} volumeId={volume.id} volumeName={volume.name}
                replaces={!volume.shared_writes} servers={storageServers} taken={new Set(volumes.map((other) => other.name))} restoreGate={operateGate} />
                : <Unmanaged removing={removing} deployed={volume.deployed} />}
            </TabBody>
          </TabsContent>
          <TabsContent value="settings" className="mt-3 min-h-0 flex-1 overflow-clip">
            <TabBody>
              <SettingsSection id="space" title="Space">
                {where?.usage ? <SettingsRow label="Used" hint={`Snapshots ${size(where.usage.snapshot_bytes)}`} commit="none"
                  control={<span className={cn("text-sm", where.warning ? "text-warning" : "text-muted-foreground")}>{where.warning ?? usedText(where)}</span>} /> : null}
                <StoreVolumeStorage key={`${volume.id}:${JSON.stringify(volume.storage)}`} state={state} removing={removing} />
              </SettingsSection>
              {removing ? <SettingsSection id="mounts" title="Mounts">
                  <SettingsEmpty title="Removed on next deploy." />
                </SettingsSection> : <StoreVolumeMounts key={`mounts:${volume.id}`} resourceId={volume.id} organizationSlug={organizationSlug} environment={environment}
                  services={services} volumes={volumes} diff={diff} replicas={replicasOf} split={split} />}
              <StoreVolumeDanger key={`danger:${volume.id}`} state={state} params={params} version={diff.version} environmentId={diff.environment.id} volumes={volumes} />
            </TabBody>
          </TabsContent>
        </Tabs>
      </div>
    </div>
  );
}

function TabBody({ children }: { children: ReactNode }) {
  return <div className="h-full overflow-y-auto pr-1 pb-8"><div className="mx-auto flex w-full max-w-2xl flex-col gap-6">{children}</div></div>;
}

function Unmanaged({ removing, deployed }: { removing: boolean; deployed: boolean }) {
  return <Empty variant="placeholder">
    <EmptyDescription>{removing ? "Removed on next deploy." : deployed ? "Managed volumes only." : "Deploy first."}</EmptyDescription>
  </Empty>;
}

function VolumeSubtitle({ where, sharedWrites, backedUp }: { where: Places | null; sharedWrites: boolean; backedUp: boolean }) {
  const kept = where === null ? null : notInUseOn(where);
  const parts = sharedWrites ? ["Shared writes · restore and move aren't available"]
    : where === null ? []
    : kept !== null ? ["Not in use", kept]
    : [where.server, where.server === null ? null : where.in_use === null ? "Not in use" : `In use by ${where.in_use}`];
  const line = parts.filter(Boolean).join(" · ");
  const bare = where !== null && kept === null && !backedUp && unprotected(where);
  if (line === "" && !bare) return null;
  return <p className="flex min-w-0 items-center gap-2 truncate text-xs text-muted-foreground">
    {line}{bare ? <Badge variant="warning">Not protected yet</Badge> : null}
  </p>;
}

function GrowableVolumeStorage({ state, recorded }: { state: StoreVolume; recorded: number }) {
  const { holders, running } = useVolumeStorageHolders(state.organizationSlug, state.environment, state.volume.id);
  return (
    <>
      <StoreVolumeSize organizationSlug={state.organizationSlug} environment={state.environment} volume={state.volume}
        recorded={recorded} holders={holders} running={running} />
      <StoreSharedWrites state={state} />
    </>
  );
}

function StoreVolumeStorage({ state, removing }: { state: StoreVolume; removing: boolean }) {
  const writer = useStoreWriter(state.organizationSlug);
  const { storage, storage_locked, recorded_storage, deployed } = state.volume;
  const [managed, holdManaged, storageCommit] = useCommitHold(storage.kind === "provisioned");
  const sizeGB = managed && storage.kind === "provisioned" ? gigabytes(storage.maximumBytes) : DEFAULT_VOLUME_GB;
  const save = (next: NonNullable<ReturnType<typeof volumeStorage>>) =>
    writer.commit({ command: "set_volume_storage", environment: state.environment, volume: state.volume.name, storage: next });
  const setManaged = (next: boolean) => {
    const write = save(next ? { kind: "provisioned", maximumBytes: Number(DEFAULT_VOLUME_GB) * 1e9 } : { kind: "docker" });
    showRefusalInline(write);
    holdManaged(next, write);
  };

  const growable = storage_locked && deployed && !removing && storage.kind === "provisioned" && recorded_storage !== undefined;
  if (growable) return <GrowableVolumeStorage state={state} recorded={recorded_storage} />;
  if (storage_locked || removing) {
    return (
      <>
        <SettingsRow label={managed ? "Managed volume" : "Docker volume"} hint="Fixed after the first deploy." commit="none"
          control={<span className="text-sm">{volumeStorageText(storage)}</span>} />
        {removing ? null : <StoreSharedWrites state={state} />}
      </>
    );
  }
  return (
    <>
      {managed ? (
        <SettingsRow label="Storage limit" commit="confirm" control={(
          <ServiceSettingInput ariaLabel="Storage limit" inputMode="decimal" suffix="GB"
            placeholder={DEFAULT_VOLUME_GB} value={sizeGB} isChanged={false}
            validate={(raw) => volumeStorage(true, raw) ? null : "Enter at least 0.001 GB."}
            onCommit={(raw) => save(volumeStorage(true, raw) ?? storage)} />
        )} />
      ) : null}
      <SettingsRow label="Plain Docker volume" hint={managed ? "Not recommended." : "No size limit. Not recommended."} commit="change"
        control={<Switch aria-label="Use a plain Docker volume (not recommended)" checked={!managed} pending={storageCommit.phase === "saving"}
          onCheckedChange={(docker) => setManaged(!docker)} />}>
        <CommitRefusal commit={storageCommit} onRetry={setManaged} />
      </SettingsRow>
      <StoreSharedWrites state={state} />
    </>
  );
}

function StoreVolumeDanger({ state, params, version, environmentId, volumes }: {
  state: StoreVolume; params: VolumeResourceRouteParams; version: string; environmentId: string; volumes: readonly VolumeListing[];
}) {
  const writer = useStoreWriter(state.organizationSlug);
  const navigate = useNavigate();
  const placements = useStagedPlacements(state.organizationSlug, state.environment, environmentId, volumes);
  // Its data goes with the Deploy that removes it, which asks first; that Deploy opens its page.
  const actions = useStoreChangeActions(state.organizationSlug, state.environment, version,
    (deploymentId) => void navigate(deploymentDestination(params, deploymentId)), placements.loss);
  const { volume } = state;
  const removing = volume.change === "delete";
  const mounts = volume.mounts.length;

  function remove() {
    // Staged: the canvas marks it Removing, and a Deploy that deletes its data asks first.
    writer.commit({ command: "remove_volume", environment: state.environment, volume: volume.name });
    void navigate({ to: ENVIRONMENT_INDEX_ROUTE_TO, params, search: (prev) => prev, resetScroll: false });
  }

  return (
    <>
      <SettingsSection id="danger" title="Danger">
        <SettingsDanger
          label={removing && volume.deployed ? "Delete its data" : removing ? "Removed on next deploy" : "Delete this volume"}
          hint={removing && volume.deployed
            ? "Its files are still on your servers. Deploying deletes them, with this environment's other changes, once you confirm."
            : removing
            ? "Nothing of it is on your servers yet. Keep the volume to undo this."
            : volume.deployed
            ? "Its data on your servers goes with it. Deploy asks you to confirm first."
            : mounts > 0 ? `Removed on next deploy, with ${mounts} mount${mounts === 1 ? "" : "s"}.` : "Removed on next deploy."}
          action={removing ? (
            <>
              {/* The staged removal goes; the Volume stays as deployed. */}
              <Button variant="outline" onClick={() => actions.discard(volumeNodePath(volume.name))}>Keep volume</Button>
              {volume.deployed ? (
                <Button variant="destructive" disabled={actions.admitting} onClick={() => actions.deploy(null)}>
                  {actions.preparingDeploy ? <Spinner data-icon="inline-start" /> : <Trash2Icon data-icon="inline-start" />}
                  Delete data
                </Button>
              ) : null}
            </>
          ) : (
            <Button variant="destructive" onClick={remove}>
              <Trash2Icon data-icon="inline-start" />
              Delete volume
            </Button>
          )} />
      </SettingsSection>
      {actions.dialog}
    </>
  );
}

function StoreSharedWrites({ state }: { state: StoreVolume }) {
  const writer = useStoreWriter(state.organizationSlug);
  return (
    <CommitSwitchRow id="volume-shared-writes" label="Allow shared writes" ariaLabel="Allow shared writes"
      hint={<>
        Lets more than one container write here. Servers pick it up at the next deploy.{" "}
        <span className="inline-flex align-middle"><InfoHint>{SHARED_VOLUME_WHY}</InfoHint></span>
      </>}
      checked={state.volume.shared_writes}
      onCommit={(sharedWrites) => writer.commit({ command: "set_volume_shared_writes", environment: state.environment, volume: state.volume.name, shared_writes: sharedWrites })} />
  );
}
