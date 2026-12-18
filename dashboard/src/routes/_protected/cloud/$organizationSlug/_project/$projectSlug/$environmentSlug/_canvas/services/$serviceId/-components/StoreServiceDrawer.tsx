import { DEFAULT_REGION } from "#/modules/machines/server-regions";
import { StoreRefused } from "#/lib/refusal";
import { lazy, Suspense, useState, type ComponentProps, type ReactNode } from "react";
import { useLoaderData, useNavigate, useParams, useSearch } from "@tanstack/react-router";
import { Schema } from "effect";
import { EllipsisIcon, PencilIcon, PlusIcon, Trash2Icon, XIcon } from "lucide-react";
import type { Change, EnvironmentRef, EnvironmentView, JsonValue, SealedLogin, ServiceListing, ServiceSettingChange, SettingRow, TemplateIndexEntry, VolumeListing } from "@ployz/sdk";
import { replicaRows } from "#/modules/config-store/replica-rows";
import { effectiveVolumes } from "#/modules/config-store/store-volumes";
import { useRegionOptions } from "#/modules/machines/server-regions.hooks";
import { replicaCap, replicaCount } from "#/modules/config-store/volume-sharing";
import { sharedRegion, type SharedRegion } from "#/modules/config-store/deploy-waits";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { GitRepoSelectorDialog, ImageSelectorDialog } from "#/routes/_protected/cloud/$organizationSlug/_project/-components/service-create/service-source-selector";
import { serviceIcon } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/canvas/service-icon";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { FieldError } from "#/components/ui/field";
import { DropdownMenu, DropdownMenuContent, DropdownMenuGroup, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuSub, DropdownMenuSubContent, DropdownMenuSubTrigger, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { sourceText } from "#/modules/config-store/store-branches";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { scalarSetting, serviceSetting, settingChange, settingError, type ServiceSettingName, type SettingSchema } from "#/modules/config-store/catalog";
import { isDatabaseTemplate, templateLabel } from "#/modules/template-catalog/template-catalog";
import { useCatalogTemplates } from "#/modules/template-catalog/template-catalog.queries";
import { changedProps, deployedVcpuLimit, serviceChanges, serviceSettingRows, settingRowsByService, settingText } from "#/modules/config-store/store-services";
import { canvasQuery, domainsQuery, requireView, useCachedStoreView, useStoreView } from "#/modules/config-store/store-view.queries";
import { useStoreWriter, type Write } from "#/modules/config-store/store-write";
import { useCommitHold } from "#/components/store-write/use-commit-hold";
import { useStorePendingName, useStorePendingNodes } from "#/modules/config-store/store-pending";
import { SettingsAddButton, SettingsDanger, SettingsFoot, SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { CommitSwitchRow } from "#/components/settings/commit-switch-row";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsDisclosure } from "./settings-disclosure";
import { StorePlacement } from "./StorePlacement";
import { SettingsField, SettingsGroup } from "#/components/settings/settings-group";
import { RowWarning } from "#/components/settings/row-warning";
import { CanvasInspectorHeader } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorHeader";
import { CanvasInspectorNotFound, CanvasInspectorPending } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorRouteStates";
import { CanvasInspectorNameEditor } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorNameEditor";
import { ENVIRONMENT_ROUTE_FROM, ENVIRONMENT_SERVICE_ROUTE_TO } from "#/lib/environment-routes";
import { RegistryCredentialsField } from "./RegistryCredentialsField";
import { getRegistryHostFromImageReference, registryHostProblem } from "#/modules/config-store/registry-credentials";
import { SealError } from "#/modules/sealing/seal-error";
import { useSealing } from "#/modules/sealing/use-sealing";
import { ServiceSettingInput } from "#/components/settings/ServiceSettingInput";
import { ServiceCommandField } from "./ServiceCommandField";
import { StorePreDeployCommand, StoreStartAfter, StoreStartCommand } from "./StoreCommandFields";
import { HealthcheckSettings } from "./HealthcheckField";
import { StoreSourceRunning, StoreSourceStrip } from "./StoreSourceStrip";
import { stagedUpdate } from "#/modules/config-store/store-freshness";
import { DeployVersionDialog, StoreBranchField, StoreDockerfileField, StorePreferredBuilderField, useRepositoryRef } from "./StoreGitFields";
import { useDeployTap } from "#/modules/deploy-approval/deploy-sheet";
import { admitDeploy } from "#/modules/config-store/admit-deploy";
import { deploymentDestination } from "#/modules/config-store/deployments/run-search";
import { SERVICE_SETTINGS_SECTIONS, type ServiceSettingsSectionId } from "./service-settings-sections";
import { useRemoveStoreService } from "./useRemoveStoreService";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { StoreNetworkingSection } from "./StoreNetworkingSection";
import { CappedHint, StoreReplicasRows } from "./StoreReplicasRows";
import { deployedServiceIdentity, useServiceRuntime } from "./useServiceRuntime";
import { useServiceAct } from "#/modules/service-act/service-act.hooks";
import { ServiceActAlert, ServiceActions, ServiceMoveAlert } from "./ServiceActions";
import { useServiceMove } from "#/modules/service-move/service-move.hooks";
import { ContainerLogs } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/logs/container-logs";
import { Skeleton } from "#/components/ui/skeleton";
import { ItemGroup } from "#/components/ui/item";
import { StoreDeploymentRows } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/DeploymentsList";
import { originFrom } from "#/modules/config-store/deployments/run-search";
import { SERVICE_PAGES, servicePageSchema } from "./service-pages";
import { DEFAULT_RANGE } from "#/lib/time-range";
import { usePrefetchServiceUptime, useUptimeEnabled } from "#/modules/uptime/uptime.queries";
import { MonitoringTab } from "./monitoring/MonitoringTab";
import { StoreAutoDeploy } from "./StoreAutoDeploy";
import { useGithubWebOrigin } from "#/modules/github/github.queries";

const StoreServiceVariablesTab = lazy(() => import("./StoreServiceVariablesTab").then(({ StoreServiceVariablesTab }) => ({ default: StoreServiceVariablesTab })));

export type StoreService = {
  organizationSlug: string;
  environment: EnvironmentRef;
  service: ServiceListing;
  /** Its Settings, defaults included, with this tab's pending edits over them. */
  rows: Map<string, SettingRow>;
  /** What the next Deploy changes, by Setting: the pink trail. */
  changes: Map<string, ServiceSettingChange>;
  /** Where its image comes from, with pending edits: connecting or disconnecting a source shows at once. */
  source: ServiceListing["source"];
  /** Setting `name`'s Store path: `SERVICE.name`. */
  path: (name: string) => string;
  /** Edits it at once, saved in the background; with `prepare`, `change` shows and `prepare`'s is sent. */
  edit: (change: Change | Change[], prepare?: () => Promise<Change>) => Write;
  set: (name: string, value: JsonValue | null) => Write;
  /** The template catalog, once read: names the template a Service came from. */
  catalog?: readonly TemplateIndexEntry[];
};

/** A Service's source as its Settings say, pending edits included; an upload only while it has none of its own. */
function sourceOf(service: ServiceListing, rows: Map<string, SettingRow>): ServiceListing["source"] {
  if (settingText(rows.get("repository")?.value)) return "git";
  if (settingText(rows.get("image")?.value)) return "image";
  if (settingText(rows.get("imageFrom")?.value)) return "image_from";
  return service.source === "uploaded" ? "uploaded" : "empty";
}

const OPTION_LABELS = new Map([
  ["unless-stopped", "Unless stopped"],
  ["always", "Always"],
  ["on-failure", "On failure"],
  ["no", "Never"],
  ["railpack", "Railpack"],
  ["dockerfile", "Dockerfile"],
  ["start-first", "Start first"],
  ["stop-first", "Stop first"],
  ["rolling", "Rolling"],
]);

const SERVICE_ROUTE_FROM = "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/services/$serviceId";

/** Whether another Service here is named or reached as `name`: Service names and Private DNS names share one space. */
const taken = (service: ServiceListing, services: readonly ServiceListing[], name: string) =>
  services.some((other) => other.id !== service.id && (other.name === name || other.private_dns === name));

function nameSchema(service: ServiceListing, services: readonly ServiceListing[]) {
  return Schema.String.check(Schema.makeFilter<string>((name) =>
    taken(service, services, name) ? `A service here is already named ${name}.` : undefined));
}

/**
 * A Service's drawer over the Config Store: its name, source and scalar Settings, labelled by the catalog. Edits save
 * through the Environment's queue; a rename or removal is staged like any other change.
 */
export function StoreServiceDrawer({ params }: { params: { organizationSlug: string; projectSlug: string; environmentSlug: string; serviceId: string } }) {
  const { store, environmentId } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const { organizationSlug } = params;
  const canvas = requireView(useStoreView(organizationSlug, canvasQuery(store)));
  const { tab, from = DEFAULT_RANGE.from, to = DEFAULT_RANGE.to } = useSearch({ from: SERVICE_ROUTE_FROM });
  const activeTab = tab ?? "settings";
  const domainsView = useCachedStoreView(organizationSlug, activeTab === "variables" ? domainsQuery(store) : null);
  const services = canvas.services.services;
  const settings = canvas.settings;
  const diff = canvas.diff;
  const volumes = effectiveVolumes(canvas.volumes.volumes, services, settings);
  const namespace = canvas.namespace.namespace;
  const domains = domainsView?.ok ? domainsView.value.domains : [];
  const writer = useStoreWriter(organizationSlug);
  const range = { from, to };
  const prefetchUptime = usePrefetchServiceUptime({ organizationSlug, environmentId }, params.serviceId);
  const uptimeEnabled = useUptimeEnabled(organizationSlug);
  const navigate = useNavigate({ from: ENVIRONMENT_SERVICE_ROUTE_TO });
  const service = services.find((candidate) => candidate.id === params.serviceId);
  const catalog = useCatalogTemplates();
  const act = useServiceAct({ organizationSlug, environmentId, service: service?.name ?? "" });
  const move = useServiceMove({ organizationSlug, environmentId, service: service?.name ?? "" });
  const shownName = useStorePendingName(organizationSlug, store, "service", service?.name ?? "");
  const arriving = useStorePendingNodes(organizationSlug, store).arriving.some((ghost) => ghost.id === params.serviceId);
  // A stale link, or removed while open (from the CLI; the drawer's own Delete closes it).
  if (!service) return arriving ? <CanvasInspectorPending /> : <CanvasInspectorNotFound noun="Service" />;

  const rows = serviceSettingRows(settings, service.name);
  const path = (name: string) => `${service.name}.${name}`;
  const edit = (change: Change | Change[], prepare?: () => Promise<Change>) =>
    writer.edit({ environment: store, changes: [change].flat(), ...(prepare && { prepare: async () => [await prepare()] }) });
  const state: StoreService = {
    organizationSlug,
    environment: store,
    service,
    rows,
    changes: serviceChanges(diff, service.id),
    source: sourceOf(service, rows),
    path,
    edit,
    set: (name, value) => edit(value === null ? { op: "unset", path: path(name) } : { op: "set", path: path(name), value }),
    catalog,
  };
  const serviceIdentity = activeTab === "logs" ? deployedServiceIdentity(state, namespace) : null;
  const managedVolume = activeTab === "monitoring"
    ? volumes.find((volume) => volume.storage.kind === "provisioned" && volume.mounts.some((mount) => mount.service === service.name)) ?? null
    : null;
  const vcpuLimit = activeTab === "monitoring" ? deployedVcpuLimit(rows, state.changes) : null;
  const rename = state.changes.get("name");
  const healthcheck = {
    value: state.rows.get("healthcheck")?.value, change: state.changes.get("healthcheck"),
    set: (value: JsonValue | null) => state.set("healthcheck", value),
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      <CanvasInspectorHeader params={params}
        actions={<ServiceActions key={service.id} state={state} namespace={namespace} act={act} move={move} environmentId={environmentId} />}>
        <div className="min-w-0"><CanvasInspectorNameEditor
          key={service.id}
          value={shownName}
          schema={nameSchema(service, services)}
          editTitle="Edit service name"
          editDescription="Other services keep reaching it at its old address."
          placeholder="Service name"
          {...changedProps(rename)}
          onRename={(name) => writer.commit({ command: "rename_service", environment: store, service: service.name, name })}
        /></div>
      </CanvasInspectorHeader>
      <div className="flex min-h-0 flex-1 flex-col px-4 pb-4">
        <ServiceActAlert act={act} />
        <ServiceMoveAlert move={move} />
        <Tabs value={activeTab}
          onValueChange={(value) => {
            if (Schema.is(servicePageSchema)(value)) void navigate({ search: (prev) => ({ ...prev, tab: value }), replace: true, resetScroll: false });
          }}
          className="flex min-h-0 flex-1 flex-col overflow-visible sm:overflow-clip">
          <TabsList variant="line" className="-mx-4 max-w-none shrink-0 overflow-x-auto sm:mx-0 sm:max-w-full">
            {SERVICE_PAGES.map((page) => (
              <TabsTrigger key={page.id} value={page.id}
                onPointerEnter={page.id === "monitoring" ? () => prefetchUptime(range) : undefined}>{page.label}</TabsTrigger>
            ))}
          </TabsList>
          <TabsContent value="deployments" className="mt-4 min-h-0 flex-1 overflow-y-auto">
            <nav aria-label="Deployments" className="mx-auto w-full max-w-2xl">
              <ItemGroup className="gap-1">
                <Suspense fallback={<Skeleton className="h-16 w-full" />}>
                  <StoreDeploymentRows service={service} origin={originFrom(params, { kind: "service", id: service.id })} />
                </Suspense>
              </ItemGroup>
            </nav>
          </TabsContent>
          <TabsContent value="logs" className="mt-4 flex min-h-0 flex-1 flex-col">
            {serviceIdentity === null ? <Skeleton className="h-16 w-full" />
              : <ContainerLogs key={service.id} selection={{ organizationSlug, projectSlug: params.projectSlug, environmentSlug: params.environmentSlug, serviceId: service.id, serviceIdentity }} />}
          </TabsContent>
          <TabsContent value="monitoring" className="mt-3 min-h-0 flex-1 overflow-clip">
            <div className="h-full overflow-y-auto pr-1 pb-8">
              <div className="mx-auto w-full max-w-2xl">
                {activeTab === "monitoring" ? (
                  <ServiceMonitoring key={service.id} state={state} namespace={namespace} organizationSlug={organizationSlug} checksUptime={uptimeEnabled} service={service} range={range}
                    vcpuLimit={vcpuLimit} volume={managedVolume}
                    onRange={(next) => {
                      const fallback = next.from === DEFAULT_RANGE.from && next.to === DEFAULT_RANGE.to;
                      void navigate({ search: (prev) => ({ ...prev, from: fallback ? undefined : next.from, to: fallback ? undefined : next.to }), replace: true, resetScroll: false });
                    }}
                    healthcheck={healthcheck} />
                ) : null}
              </div>
            </div>
          </TabsContent>
          <TabsContent value="settings" className="mt-3 min-h-0 flex-1 overflow-clip">
            {activeTab === "settings" ? (
              <StoreServiceSettingsTab
                params={params}
                state={state}
                services={services}
                settings={settings}
                volumes={volumes}
                catalog={catalog}
                healthcheck={healthcheck}
              />
            ) : null}
          </TabsContent>
          <TabsContent value="variables" className="mt-4 overflow-y-auto">
            {activeTab === "variables" ? (
              <Suspense fallback={<Skeleton className="h-16 w-full" />}>
                <StoreServiceVariablesTab key={service.id} organizationSlug={organizationSlug} environment={store} service={service} services={services} settings={settings} changes={state.changes} broken={diff.broken ?? []} domains={domains} />
              </Suspense>
            ) : null}
          </TabsContent>
        </Tabs>
      </div>
    </div>
  );
}

function StoreServiceSettingsTab({
  params,
  state,
  services,
  settings,
  volumes,
  catalog,
  healthcheck,
}: {
  params: { organizationSlug: string; projectSlug: string; environmentSlug: string; serviceId: string };
  state: StoreService;
  services: readonly ServiceListing[];
  settings: EnvironmentView;
  volumes: readonly VolumeListing[];
  catalog: readonly TemplateIndexEntry[] | undefined;
  healthcheck: { value: JsonValue | undefined; change: ServiceSettingChange | undefined; set: (value: JsonValue | null) => Write };
}) {
  const { organizationSlug } = params;
  const { service } = state;
  const { machines, volumeCopies } = useRuntimeLens(organizationSlug);
  const database = isDatabaseTemplate(service.template, catalog);
  const explicitByService = settingRowsByService(settings);
  const replicasOf = (name: string) => replicaCount(explicitByService.get(name)?.get("replicas"));
  const home = settings.region ?? DEFAULT_REGION;
  // A volume without shared writes holds this service to one replica. More than one already (from before the rule)
  // isn't capped: its volume's writers warning says so, with the fix.
  const cap = replicaCap(service.name, volumes);
  const capped = cap && replicasOf(service.name) <= 1 ? cap : null;
  const hasVolume = volumes.some((volume) => volume.mounts.some((mount) => mount.service === service.name));
  const hasSharedVolume = hasVolume && volumes.some((volume) =>
    volume.mounts.length > 1 && volume.mounts.some((mount) => mount.service === service.name));
  const restartPolicy = state.rows.get("restartPolicy");
  const buildMethod = settingText(state.rows.get("buildMethod")?.value ?? state.rows.get("buildMethod")?.default);
  const field = (name: ServiceSettingName) => <StoreSettingField key={`${service.id}:${name}`} state={state} name={name} />;
  const consumers = services
    .filter((other) => settingText(explicitByService.get(other.name)?.get("imageFrom")?.value) === service.name)
    .map(({ name }) => name);
  const sharing = hasSharedVolume
    ? sharedRegion(service.name, {
      home,
      volumes,
      copies: volumeCopies,
      servers: machines,
      services: services.map(({ name }) => ({ name, replicas: replicasValue(explicitByService.get(name)?.get("replicas")) })),
    })
    : null;
  const bodies = {
    source: <StoreSourceSection key={service.id} state={state} services={services} consumers={consumers} />,
    networking: (
      <StoreNetworkingSection key={service.id} state={state} privateFirst={database}
        validatePrivateDns={(raw) => raw === "" ? null : settingError(serviceSetting("privateDns"), raw)
          ?? (taken(service, services, raw) ? `A service here is already reached as ${raw}.` : null)} />
    ),
    storage: database && !hasVolume ? <SettingsRow label="Volume" commit="none"><RowWarning>No volume. Data is lost on redeploy.</RowWarning></SettingsRow> : null,
    scale: <>
      <StoreReplicas state={state} home={home} oneRegion={hasVolume}
        sharing={sharing}
        capped={capped ? <CappedHint params={params} volume={capped} /> : undefined} />
      <StorePlacement key={service.id} value={state.rows.get("placement")?.value} deployed={state.changes.get("placement")?.before ?? state.rows.get("placement")?.value}
        onChange={(next) => state.set("placement", next)} />
      <StoreResourceLimits key={service.id} state={state} />
    </>,
    build: state.source === "git" ? <>
      {field("buildMethod")}
      {buildMethod === "dockerfile" ? <StoreDockerfile key={service.id} state={state} /> : field("buildCommand")}
      <StorePreferredBuilderField key={service.id} organizationSlug={organizationSlug} value={policyText(state.rows.get("preferredBuilder")?.value)}
        onSet={(builder) => state.set("preferredBuilder", builder)} />
    </> : null,
    deploy: <>
      <StoreStartCommand key={service.id} state={state} railpack={state.source === "git" && buildMethod !== "dockerfile"} />
      <StorePreDeploy key={service.id} state={state} />
      <HealthcheckSettings key={service.id} {...healthcheck} />
      <StoreStartAfter key={service.id} state={state} services={services} />
      <SettingsGroup label="Restarts" commit="none">
        <StoreSettingField key={`${service.id}:restartPolicy`} state={state} name="restartPolicy" groupLabel="Policy" />
        {(restartPolicy?.value ?? restartPolicy?.default) === "on-failure" ? <StoreSettingField key={`${service.id}:maxRetries`} state={state} name="maxRetries" groupLabel="Max retries" /> : null}
      </SettingsGroup>
      {field("updateOrder")}
      <SettingsGroup label="Stopping" commit="none">
        <StoreSettingField key={`${service.id}:stopSignal`} state={state} name="stopSignal" groupLabel="Signal" />
        <StoreSettingField key={`${service.id}:stopGracePeriod`} state={state} name="stopGracePeriod" groupLabel="Grace period" />
      </SettingsGroup>
    </>,
    danger: <StoreDangerSection key={service.id} state={state} />,
  } satisfies Record<ServiceSettingsSectionId, ReactNode>;

  return (
    <div className="h-full overflow-y-auto pr-1 pb-8">
      <div className="mx-auto flex w-full max-w-2xl flex-col gap-6">
        {SERVICE_SETTINGS_SECTIONS.flatMap((section) => {
          const body = bodies[section.id];
          return body ? [(
            <SettingsSection key={section.id} id={section.id} title={section.label}>
              {body}
            </SettingsSection>
          )] : [];
        })}
      </div>
    </div>
  );
}

/** Optional Settings a blank input leaves unset: commands, and the root directory (whose `/` is the default). */
const COMMANDS = new Map<ServiceSettingName, { placeholder: string; unset?: string }>([
  // Placeholders say what happens while unset, never a guess at this Service's stack.
  ["buildCommand", { placeholder: "Detected by Railpack" }],
  ["rootDir", { placeholder: "/apps/api", unset: "/" }],
]);

/** One-line hints for rows whose catalog description runs long; the rest use the catalog's words. */
// Most rows need none: the label and the placeholder say it. A hint only where it changes a decision.
const HINTS = new Map<ServiceSettingName, string | undefined>([
  ["cpuLimit", undefined],
  ["memLimit", undefined],
  ["restartPolicy", undefined],
  ["updateOrder", undefined],
  ["stopGracePeriod", undefined],
]);
const hint = (name: ServiceSettingName, setting: SettingSchema) => HINTS.has(name) ? HINTS.get(name) : setting.description;
/** What an unset limit means, shown in its empty field. */
const UNSET = new Map<ServiceSettingName, string>([
  ["cpuLimit", "No limit"], ["memLimit", "No limit"], ["updateOrder", "Automatic"], ["stopSignal", "Auto"], ["stopGracePeriod", "30"], ["preDeployTimeout", "300"],
]);
/** The choice that unsets a Setting whose empty value means something, such as an automatic update order. */
const UNSET_CHOICE = "unset";

const SUFFIXES = new Map<ServiceSettingName, string>([["memLimit", "GB"], ["cpuLimit", "vCPUs"], ["stopGracePeriod", "s"], ["preDeployTimeout", "s"]]);

/** What the unset choice does, shown under it. */
const UNSET_HELP = new Map<ServiceSettingName, string>([["updateOrder", "Stop first with a volume, else start first."]]);

/** What each choice does, shown under it. */
const OPTION_HELP = new Map([
  ["unless-stopped", "Restart unless you stop it."],
  ["always", "Restart whenever it stops."],
  ["on-failure", "Restart when it exits with an error, up to Max retries."],
  ["no", "Never restart."],
  ["start-first", "New copies start before old ones stop."],
  ["stop-first", "Old copies stop first. Brief downtime."],
  ["rolling", "Stop first, one server at a time."],
]);

function ServiceMonitoring({ state, namespace, ...props }: Omit<ComponentProps<typeof MonitoringTab>, "placedOn"> & { state: StoreService; namespace: string | null }) {
  const runtime = useServiceRuntime(state, namespace);
  return <MonitoringTab {...props} placedOn={new Set(runtime?.containers.map((container) => container.machineId)).size} />;
}

const policyText = (value: JsonValue | undefined) => value === null || value === undefined ? null : String(value);

/** Saves one scalar Setting, and keeps a Store refusal (a rule the panel didn't foresee) to show on its row. */
function useSettingEdit(state: StoreService, name: ServiceSettingName) {
  const [refusal, setRefusal] = useState<string | null>(null);
  const setting = scalarSetting(name);
  const edit = (raw: string) => {
    setRefusal(null);
    const transaction = state.edit(settingChange(state.path(name), setting, raw));
    // Only a conflict shows on the row; every failure still reaches the caller through the returned transaction.
    transaction.catch((error: Error) => {
      if (error instanceof StoreRefused && error.code === "conflict") setRefusal(error.message);
    });
    return transaction;
  };
  return { setting, refusal, edit };
}

/** A number or text Setting's input, with its unit and what blank means. */
function StoreSettingInput({ state, name, setting, row, onCommit }: {
  state: StoreService; name: ServiceSettingName; setting: SettingSchema; row: SettingRow; onCommit: (raw: string) => Write;
}) {
  return (
    <ServiceSettingInput
      ariaLabel={setting.title}
      inputMode={setting.type === "integer" ? "numeric" : setting.type === "number" ? "decimal" : "text"}
      suffix={SUFFIXES.get(name)}
      placeholder={UNSET.get(name) ?? (settingText(setting.default) || undefined)}
      value={settingText(row.value)}
      {...changedProps(state.changes.get(name), (value) => settingText(value) || (UNSET.get(name) ?? ""))}
      validate={(raw) => settingError(setting, raw)}
      onCommit={onCommit}
    />
  );
}

/** One scalar Setting as the catalog describes it: its title, help, bounds and choices. */
function StoreSettingField({ state, name, groupLabel }: { state: StoreService; name: ServiceSettingName; groupLabel?: string }) {
  const { setting, refusal, edit } = useSettingEdit(state, name);
  const row = state.rows.get(name);
  const [current, hold] = useCommitHold(settingText(row?.value ?? row?.default));
  // Settings that don't apply to this source (a Dockerfile path on an image) have no row.
  if (!row) return null;
  const change = state.changes.get(name);

  if (setting.type === "boolean") {
    return (
      <CommitSwitchRow id={`setting-${name}`} label={setting.title} ariaLabel={setting.title} hint={hint(name, setting)}
        checked={current === "true"} onCommit={(next) => state.set(name, next)} />
    );
  }
  if (setting.type === "array") return <StoreListField state={state} name={name} setting={setting} row={row} />;
  const command = COMMANDS.get(name);
  if (command) {
    return (
      <ServiceCommandField label={setting.title} groupLabel={groupLabel} description={hint(name, setting)} placeholder={command.placeholder}
        value={row.value === null || settingText(row.value) === command.unset ? null : settingText(row.value)}
        {...changedProps(change)}
        validate={(raw) => settingError(setting, raw)} onCommit={(value) => edit(value === null || value === command.unset ? "" : value)} />
    );
  }

  // The input says a refused write itself, with Retry, so only the Select below needs the refusal here.
  if (!setting.enum) {
    const control = <StoreSettingInput state={state} name={name} setting={setting} row={row} onCommit={edit} />;
    return groupLabel
      ? <SettingsField label={groupLabel} commit="confirm" control={control} />
      : <SettingsRow label={setting.title} hint={hint(name, setting)} commit="confirm" control={control} />;
  }
  const unset = UNSET.get(name);
  const options = unset ? [UNSET_CHOICE, ...setting.enum] : setting.enum;
  const choice = (text: string) => unset && text === "" ? UNSET_CHOICE : text;
  const label = (option: string) => option === UNSET_CHOICE && unset ? unset : OPTION_LABELS.get(option) ?? option;
  const help = (option: string) => option === UNSET_CHOICE ? UNSET_HELP.get(name) : OPTION_HELP.get(option);
  const shown = choice(current);
  const control = (
      <Select value={shown} onValueChange={(next) => {
        if (next === null || next === shown) return;
        const raw = next === UNSET_CHOICE ? "" : next;
        hold(raw, edit(raw));
      }}>
        <SelectTrigger aria-label={setting.title} className={help(shown) ? "py-1.5 data-[size=default]:h-auto" : undefined} data-changed={change ? true : undefined}
          title={change ? `Deployed: ${label(choice(settingText(change.before)))}` : undefined}>
          <SelectValue>
            <span className="flex flex-col items-start">
              <span>{label(shown)}</span>
              {help(shown) ? <span className="text-xs text-muted-foreground">{help(shown)}</span> : null}
            </span>
          </SelectValue>
        </SelectTrigger>
        <SelectContent>
          <SelectGroup>
            {options.map((option) => (
              <SelectItem key={option} value={option} label={label(option)}>
                <span className="flex flex-col">
                  <span>{label(option)}</span>
                  {help(option) ? <span className="text-xs text-muted-foreground">{help(option)}</span> : null}
                </span>
              </SelectItem>
            ))}
          </SelectGroup>
        </SelectContent>
      </Select>
  );
  const error = refusal ? <FieldError>{refusal}</FieldError> : null;
  return groupLabel
    ? <SettingsField label={groupLabel} commit="change" control={control}>{error}</SettingsField>
    : <SettingsRow label={setting.title} hint={hint(name, setting)} commit="change" control={control}>{error}</SettingsRow>;
}

/** Whether Setting `name` holds a value other than the one that means unset. */
const isSet = (state: StoreService, name: ServiceSettingName, unset?: string) => {
  const value = state.rows.get(name)?.value;
  if (value === null || value === undefined) return false;
  if (Array.isArray(value)) return value.length > 0;
  return settingText(value) !== unset;
};

/** A Setting most Services never set, behind its `+ X` until it holds a value. */
function StoreOptionalField({ state, name, addLabel, unset }: { state: StoreService; name: ServiceSettingName; addLabel: string; unset?: string }) {
  if (!state.rows.get(name)) return null;
  const setting = scalarSetting(name);
  return (
    <SettingsDisclosure label={setting.title} addLabel={addLabel} configured={isSet(state, name, unset)}>
      {() => <StoreSettingField state={state} name={name} />}
    </SettingsDisclosure>
  );
}

const replicasValue = (row: SettingRow | undefined): JsonValue => row?.value ?? row?.default ?? 1;

function StoreReplicas({ state, home, capped, oneRegion, sharing }: {
  state: StoreService;
  home: string;
  capped: ReactNode;
  oneRegion: boolean;
  sharing: SharedRegion | null;
}) {
  const row = state.rows.get("replicas");
  const change = state.changes.get("replicas");
  const unset = row?.default ?? 1;
  const value = replicasValue(row);
  const deployedUnset = change?.before === null;
  const options = useRegionOptions(state.organizationSlug, replicaRows(value, home).map(({ region }) => region));
  const { machines } = useRuntimeLens(state.organizationSlug);
  return (
    <StoreReplicasRows options={options} servers={machines} home={home} capped={capped} oneRegion={oneRegion} sharing={sharing}
      value={value} deployed={change ? change.before ?? unset : value} changed={change !== undefined}
      onChange={(next) => state.set("replicas", deployedUnset && next === unset ? null : next)} />
  );
}

function StorePreDeploy({ state }: { state: StoreService }) {
  const configured = isSet(state, "preDeployCommand");
  return (
    <SettingsDisclosure label="Pre-deploy command" addLabel="Pre-deploy command" configured={configured}>
      {(close) => (
        <SettingsGroup label="Pre-deploy command" commit="change" control={
          <Button type="button" variant="ghost" size="icon-sm" aria-label="Remove pre-deploy command"
            onClick={() => {
              const set = (["preDeployCommand", "preDeployTimeout"] as const).filter((name) => isSet(state, name, UNSET.get(name)));
              if (set.length === 0) return close();
              state.edit(set.map((name) => ({ op: "unset", path: state.path(name) })));
            }}>
            <XIcon />
          </Button>
        }>
          <StorePreDeployCommand state={state} groupLabel="Command" />
          <StoreSettingField state={state} name="preDeployTimeout" groupLabel="Timeout" />
        </SettingsGroup>
      )}
    </SettingsDisclosure>
  );
}

/** CPU and memory limits: one setting most Services never set, both off by one X. */
function StoreResourceLimits({ state }: { state: StoreService }) {
  const configured = isSet(state, "cpuLimit") || isSet(state, "memLimit");
  return (
    <SettingsDisclosure label="Resource limits" addLabel="Resource limits" configured={configured}>
      {(close) => (
        <SettingsGroup label="Resource limits" hint="Blank means no limit." commit="change" control={
          <Button type="button" variant="ghost" size="icon-sm" aria-label="Remove resource limits"
            onClick={() => {
              if (!configured) return close();
              if (isSet(state, "cpuLimit")) state.set("cpuLimit", null);
              if (isSet(state, "memLimit")) state.set("memLimit", null);
            }}>
            <XIcon />
          </Button>
        }>
          <StoreLimitField state={state} name="cpuLimit" />
          <StoreLimitField state={state} name="memLimit" />
        </SettingsGroup>
      )}
    </SettingsDisclosure>
  );
}

function StoreLimitField({ state, name }: { state: StoreService; name: ServiceSettingName }) {
  const { setting, edit } = useSettingEdit(state, name);
  const row = state.rows.get(name);
  if (!row) return null;
  return (
    <SettingsField label={setting.title} commit="confirm"
      control={<StoreSettingInput state={state} name={name} setting={setting} row={row} onCommit={edit} />} />
  );
}

/** A Git Service's Dockerfile, with the repository's Dockerfiles as suggestions. */
function StoreDockerfile({ state }: { state: StoreService }) {
  const repository = settingText(state.rows.get("repository")?.value);
  const gitRef = useRepositoryRef(state.organizationSlug, state.environment, repository);
  return (
    <StoreDockerfileField organizationSlug={state.organizationSlug} gitRef={gitRef} branch={settingText(state.rows.get("branch")?.value)}
      value={settingText(state.rows.get("dockerfilePath")?.value)} change={state.changes.get("dockerfilePath")}
      onCommit={(raw) => state.edit(settingChange(state.path("dockerfilePath"), serviceSetting("dockerfilePath"), raw))} />
  );
}

/** A list Setting, like watch paths: each entry a removable badge, one added at a time. */
function StoreListField({ state, name, setting, row }: { state: StoreService; name: ServiceSettingName; setting: SettingSchema; row: SettingRow }) {
  const [adding, setAdding] = useState("");
  const list = Schema.is(Schema.Array(Schema.String))(row.value) ? row.value : [];
  const change = state.changes.get(name);
  const save = (next: readonly string[]) => state.set(name, next.length ? [...next] : null);
  const add = () => {
    const next = adding.trim();
    if (next && !list.includes(next)) save([...list, next]);
    setAdding("");
  };
  return (
    <SettingsRow label={setting.title} hint={setting.description} commit="confirm" control={
      <div className="flex items-center gap-2">
        <Input aria-label={`New ${setting.title.toLowerCase()}`} placeholder="/src/**" value={adding}
          data-changed={change ? true : undefined} title={change ? `Deployed: ${settingText(change.before) || "none"}` : undefined}
          onChange={(event) => setAdding(event.target.value)}
          onKeyDown={(event) => { if (event.key === "Enter") { event.preventDefault(); add(); } }} />
        <Button type="button" variant="outline" onClick={add}><PlusIcon data-icon="inline-start" />Add</Button>
      </div>
    }>
      {list.length ? (
        <div className="flex flex-wrap gap-2">
          {list.map((entry) => (
            <Badge key={entry} variant="secondary">
              {entry}
              <button type="button" aria-label={`Remove ${entry}`} className="-mr-0.5 ml-1 rounded-sm opacity-70 hover:opacity-100"
                onClick={() => save(list.filter((other) => other !== entry))}>
                <XIcon className="size-3" />
              </button>
            </Badge>
          ))}
        </div>
      ) : null}
    </SettingsRow>
  );
}

type SourceKind = "image" | "repository" | "imageFrom";
const SOURCES = {
  repository: { label: "GitHub repository", icon: serviceIcon("git") },
  image: { label: "Container image", icon: serviceIcon("image") },
  imageFrom: { label: "Another service's image", icon: serviceIcon("image_from") },
} satisfies Record<SourceKind, { label: string; icon: ReactNode }>;
const KINDS = ["repository", "image", "imageFrom"] as const;
const kindOf = (source: ServiceListing["source"]): SourceKind =>
  source === "git" ? "repository" : source === "image_from" ? "imageFrom" : "image";

/** A source the next deploy drops: what was deployed, struck through. */
function RemovedSource({ state, kind }: { state: StoreService; kind: SourceKind }) {
  const before = state.changes.get(kind)?.before;
  if (before === null || before === undefined || isSet(state, kind)) return null;
  return (
    <SettingsListItem media={SOURCES[kind].icon} label={settingText(before)} hint="Removed on your next deploy." tone="removed" commit="none" />
  );
}

function ImageFromItems({ services, onPick }: { services: readonly ServiceListing[]; onPick: (name: string) => void }) {
  return services.map((service) => (
    <DropdownMenuItem key={service.id} onClick={() => onPick(service.name)}>{service.name}</DropdownMenuItem>
  ));
}

export function StoreSourceSection({ state, services = [], consumers = [] }: {
  state: StoreService; services?: readonly ServiceListing[];
  consumers?: readonly string[];
}) {
  const [picking, setPicking] = useState<{ kind: SourceKind; replacing: boolean } | null>(null);
  const [credentials, setCredentials] = useState(false);
  const [versioning, setVersioning] = useState(false);
  const githubWeb = useGithubWebOrigin();
  const set = (name: SourceKind | "branch", value: string | null) => state.set(name, value);
  const close = (open: boolean) => { if (!open) setPicking(null); };
  const kind = kindOf(state.source);
  // Staged: the Service is empty again once deployed; its settings for this source stay until then.
  const disconnect = () => state.set(kind, null);
  const setting = serviceSetting(kind);
  const [value, hold] = useCommitHold(settingText(state.rows.get(kind)?.value));
  const change = state.changes.get(kind);
  // Its parts change as one row, so what was deployed is the whole source.
  const deployed = `Deployed: ${sourceText(state.changes.get("source")?.before ?? null) || "none"}`;
  const gitRef = useRepositoryRef(state.organizationSlug, state.environment, value);
  const builders = services.filter((service) => service.source === "git" && service.id !== state.service.id);

  if (state.source === "uploaded") {
    return (
      <SettingsRow label="Uploaded" commit="none"
        hint="Connect a repository or add an image to ship new code." />
    );
  }

  // A pick replaces the source, so switching kinds drops the old one in the same breath.
  const pick = (picked: SourceKind, next: string, replacing = picking?.replacing === true) => {
    setPicking(null);
    const write = replacing
      ? state.edit([{ op: "unset", path: state.path(kind) }, { op: "set", path: state.path(picked), value: next }])
      : set(picked, next);
    if (picked === kind || state.source === "empty") hold(next, write);
  };
  const dialogs = <>
    <ImageSelectorDialog open={picking?.kind === "image"} initialImage={kind === "image" ? value : undefined} onOpenChange={close}
      onSelectImage={(image) => pick("image", image)} />
    <GitRepoSelectorDialog open={picking?.kind === "repository"} onOpenChange={close} organizationSlug={state.organizationSlug}
      onSelectRepo={({ fullName }) => pick("repository", fullName)} />
  </>;

  if (state.source === "empty") {
    const removed = KINDS.filter((candidate) => state.changes.get(candidate)?.before != null);
    return <>
      {removed.length ? (
        <SettingsList label="Source">
          {removed.map((candidate) => <RemovedSource key={candidate} state={state} kind={candidate} />)}
        </SettingsList>
      ) : null}
      <SettingsEmpty title="No source">A deploy without a source fails.</SettingsEmpty>
      <SettingsFoot>
        {(["repository", "image"] as const).map((candidate) => (
          <SettingsAddButton key={candidate}
            onClick={() => setPicking({ kind: candidate, replacing: false })}>{SOURCES[candidate].label}</SettingsAddButton>
        ))}
        <DropdownMenu>
          <DropdownMenuTrigger disabled={builders.length === 0} render={<Button type="button" variant="outline" size="sm" />}>
            <PlusIcon data-icon="inline-start" />{SOURCES.imageFrom.label}
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start">
            <ImageFromItems services={builders} onPick={(name) => pick("imageFrom", name, false)} />
          </DropdownMenuContent>
        </DropdownMenu>
      </SettingsFoot>
      {dialogs}
    </>;
  }

  const connecting = change !== undefined && change.before === null;
  const hasCredentials = state.rows.get("registryCredential")?.value != null || state.changes.has("registryCredential");
  const others = KINDS.filter((candidate) => candidate !== kind);
  return <>
    <SettingsList label="Source">
      {others.map((candidate) => <RemovedSource key={candidate} state={state} kind={candidate} />)}
      <SettingsListItem media={SOURCES[kind].icon}
        label={kind === "repository"
          ? <a className="truncate hover:underline" href={`${githubWeb}/${value}`} target="_blank" rel="noreferrer" title={change ? deployed : undefined}>{value}</a>
          : <span className={kind === "image" ? "truncate font-mono" : "truncate"} title={change ? deployed : undefined}>{value}</span>}
        hint={connecting ? "Connects on your next deploy." : (
          <StoreSourceRunning organizationSlug={state.organizationSlug} environment={state.environment} serviceId={state.service.id}
            staged={stagedUpdate(state.changes.get("update")?.after)}
            fallback={state.service.template ? `From the ${templateLabel(state.service.template, state.catalog)} template.` : undefined} />
        )}
        tone={connecting ? "new" : change ? "changed" : undefined}
        commit="change"
        actions={<>
          {kind === "imageFrom" ? (
            <DropdownMenu>
              <DropdownMenuTrigger render={<Button type="button" variant="ghost" size="icon-sm" aria-label={`Change ${setting.title.toLowerCase()}`} />}>
                <PencilIcon />
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <ImageFromItems services={builders} onPick={(name) => pick("imageFrom", name, false)} />
              </DropdownMenuContent>
            </DropdownMenu>
          ) : (
            <Button type="button" variant="ghost" size="icon-sm" aria-label={`Change ${setting.title.toLowerCase()}`}
              onClick={() => setPicking({ kind, replacing: false })}>
              <PencilIcon />
            </Button>
          )}
          <DropdownMenu>
            <DropdownMenuTrigger render={<Button type="button" variant="ghost" size="icon-sm" aria-label="Source actions" />}>
              <EllipsisIcon />
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-auto">
              {kind === "repository" ? (
                <>
                  <DropdownMenuGroup>
                    <DropdownMenuItem disabled={gitRef === undefined || !settingText(state.rows.get("branch")?.value)} onClick={() => setVersioning(true)}>
                      Deploy a version…
                    </DropdownMenuItem>
                  </DropdownMenuGroup>
                  <DropdownMenuSeparator />
                </>
              ) : null}
              <DropdownMenuGroup>
                {others.map((candidate) => candidate === "imageFrom" ? (
                  <DropdownMenuSub key={candidate}>
                    <DropdownMenuSubTrigger disabled={builders.length === 0}>
                      Switch to {SOURCES.imageFrom.label.toLowerCase()}
                    </DropdownMenuSubTrigger>
                    <DropdownMenuSubContent>
                      <ImageFromItems services={builders} onPick={(name) => pick("imageFrom", name, true)} />
                    </DropdownMenuSubContent>
                  </DropdownMenuSub>
                ) : (
                  <DropdownMenuItem key={candidate}
                    onClick={() => setPicking({ kind: candidate, replacing: true })}>
                    Switch to {SOURCES[candidate].label.toLowerCase()}
                  </DropdownMenuItem>
                ))}
                {kind === "image" && !hasCredentials ? <DropdownMenuItem onClick={() => setCredentials(true)}>Registry credentials</DropdownMenuItem> : null}
              </DropdownMenuGroup>
              <DropdownMenuSeparator />
              <DropdownMenuGroup>
                <DropdownMenuItem variant="destructive" onClick={disconnect}>
                  Disconnect
                </DropdownMenuItem>
              </DropdownMenuGroup>
            </DropdownMenuContent>
          </DropdownMenu>
        </>} />
    </SettingsList>
    {change || ["source", "branch", "update"].some((name) => state.changes.has(name)) || state.service.rollout ? null : (
      <StoreSourceStrip organizationSlug={state.organizationSlug} environment={state.environment} serviceId={state.service.id}
        onUpdate={(update) => void state.set("update", update)} />
    )}
    {kind === "repository" ? (
      <>
        <StoreBranchField organizationSlug={state.organizationSlug} repository={value} gitRef={gitRef} value={settingText(state.rows.get("branch")?.value)}
          change={state.changes.get("branch")} onSet={(branch) => set("branch", branch)} />
        <StoreOptionalField state={state} name="rootDir" addLabel="Root directory" unset="/" />
        <StoreAutoDeploy state={state} />
        {settingText(state.rows.get("autoDeploy")?.value ?? state.rows.get("autoDeploy")?.default) === "true" ? <StoreSettingField state={state} name="waitForCi" /> : null}
        <StoreOptionalField state={state} name="watchPaths" addLabel="Watch paths" />
      </>
    ) : kind === "image" ? (
      <>
        <StoreRegistryCredentials state={state} image={value} opened={credentials} onClose={() => setCredentials(false)} />
        <StoreAutoDeploy state={state} />
      </>
    ) : null}
    {dialogs}
    {versioning && kind === "repository" && gitRef !== undefined ? (
      <DeployVersion state={state} consumers={consumers} repository={value} gitRef={gitRef} onDone={() => setVersioning(false)} />
    ) : null}
  </>;
}

function DeployVersion({ state, consumers, repository, gitRef, onDone }: {
  state: StoreService; consumers: readonly string[]; repository: string; gitRef: { repositoryId: number; installationId: number }; onDone: () => void;
}) {
  const [picking, setPicking] = useState(true);
  const [picked, setPicked] = useState<string | null>(null);
  const tap = useDeployTap(state.organizationSlug);
  const params = useParams({ from: SERVICE_ROUTE_FROM });
  const navigate = useNavigate();
  const branch = settingText(state.changes.get("branch")?.before ?? state.rows.get("branch")?.value);
  const deploy = async (commit: string) => {
    setPicking(false);
    setPicked(commit);
    const id = crypto.randomUUID();
    const command = { ...admitDeploy(state.environment, id, { services: [state.service.name, ...consumers] }), at: { [state.service.name]: commit } };
    const started = await tap.admit(command).then(() => true, () => false);
    onDone();
    if (started) void navigate(deploymentDestination(params, id));
  };
  const working = tap.preparing || tap.signing;
  return (
    <DeployVersionDialog open={picking || working} onOpenChange={(open) => { if (!open && !working) onDone(); }}
      preparingSha={working ? picked : null} organizationSlug={state.organizationSlug}
      repository={repository} gitRef={gitRef} branch={branch} onPick={(commit) => void deploy(commit)} />
  );
}

/**
 * A private image's pull credentials. A new secret is sealed here for the image's registry and replaces the stored
 * one at once; turning them off is staged and keeps the stored secret, which Restore turns back on. Reads show only
 * that there is one.
 */
function StoreRegistryCredentials({ state, image, opened, onClose }: { state: StoreService; image: string; opened: boolean; onClose: () => void }) {
  const { sealer } = useSealing(state.organizationSlug);
  const row = state.rows.get("registryCredential");
  const [configured, hold] = useCommitHold(row !== undefined && row.value !== null);
  const change = state.changes.get("registryCredential");
  if (!row || !(opened || configured || change)) return null;
  const shown = (value: JsonValue) => value === null ? "None" : "Configured";
  return (
    <RegistryCredentialsField
      label={serviceSetting("registryCredential").title}
      image={image}
      configured={configured}
      username={null}
      changed={change !== undefined}
      baselineValue={change ? shown(change.before) : undefined}
      onSet={({ username, secret }) => {
        const path = state.path("registryCredential");
        const write = state.edit({ op: "set", path, value: { secret: true } }, async () => {
          const problem = registryHostProblem(image);
          if (problem) throw new SealError(problem);
          const { publicKey } = await sealer();
          let login: SealedLogin;
          try {
            const { sealLogin } = await import("@ployz/sdk/authority");
            login = sealLogin(publicKey, getRegistryHostFromImageReference(image), username === null ? { password: secret } : { username, password: secret });
          } catch {
            throw new SealError(UNSEALED_LOGIN);
          }
          return { op: "set", path, value: login };
        });
        hold(true, write);
        return write;
      }}
      startOpen={opened && !configured}
      onClose={onClose}
      onClear={() => hold(false, state.set("registryCredential", null))}
      onRestore={!configured && change?.before != null ? () => hold(true, state.set("registryCredential", { secret: true })) : undefined}
    />
  );
}

const UNSEALED_LOGIN = "Couldn't seal these credentials, so nothing was saved. Try again.";

/** A saved Service's deletion is staged until the next deploy; a new one's is gone at once, so it asks first. */
export function StoreDangerSection({ state }: { state: StoreService }) {
  const remove = useRemoveStoreService(state.environment, state.service);
  const isNew = state.service.change === "create";
  const [confirming, setConfirming] = useState(false);
  return (
    <>
      <SettingsDanger label="Delete this service"
        hint={isNew ? "It's new, so it's deleted at once, with its unsaved settings." : "The service is removed on your next deploy."}
        action={(
          <Button variant="destructive" onClick={isNew ? () => setConfirming(true) : remove}>
            <Trash2Icon data-icon="inline-start" />
            Delete service
          </Button>
        )} />
      <ConfirmDialog open={confirming} onOpenChange={setConfirming} title="Delete this service?"
        description={`${state.service.name} is new and will be deleted, with its unsaved settings.`}
        actionLabel="Delete" variant="destructive" onConfirm={remove} />
    </>
  );
}
