import { useCollectionScope } from "#/collections/use-collection-scope";
import { useStillHere } from "#/hooks/use-still-here";
import { preloadGithubRepos } from "#/modules/github/github.collection";
import { Suspense, useEffect, useRef, useState } from "react";
import { Command as CommandPrimitive } from "cmdk";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { TemplateSpec } from "@ployz/sdk";
import { sealingQueryOptions } from "#/modules/sealing/sealing.queries";
import { BlocksIcon, ChevronRightIcon } from "lucide-react";
import { useNavigate } from "@tanstack/react-router";
import { toast } from "sonner";
import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { InputGroupInput } from "#/components/ui/input-group";
import { SourcePickerInput, SourcePickerLayout } from "./source-picker-layout";
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandItem,
  CommandList,
  CommandShortcut,
} from "#/components/ui/command";
import {
  GitRepoSelector,
  GitRepoSelectorFooter,
  ImageSelector,
} from "./service-source-selector";
import {
  type CreateMenuItem,
  type CreatePanel,
  getCreateMenuItems,
} from "./create-menu-items";
import { Spinner } from "#/components/ui/spinner";
import { isUnauthorized, toErrorMessage } from "#/lib/error-message";
import {
  ENVIRONMENT_INDEX_ROUTE_TO,
  ENVIRONMENT_SERVICE_ROUTE_TO,
} from "#/lib/environment-routes";
import {
  type CreatedService,
  type NewServicePlacement,
  useCreateStoreService,
} from "./useServiceCreator";
import {
  requiresConfigureForm,
  useInstallTemplate,
} from "./use-install-template";
import {
  TemplateConfigureForm,
  type TemplateConfigureSubmission,
} from "./template-configure-form";
import { newProjectName, randomName, type NewServiceSource } from "#/modules/config-store/store-services";
import {
  environmentsQuery,
  fetchStoreView,
  projectsQuery,
} from "#/modules/config-store/store-view.queries";
import { catalogTemplatesOptions, templateSpecOptions, useCatalogTemplates } from "#/modules/template-catalog/template-catalog.queries";
import type { CatalogTemplate } from "#/modules/template-catalog/template-catalog";
import { showRefusalInline, useStoreWriter } from "#/modules/config-store/store-write";
import { useNewEnvironmentRegion } from "#/modules/machines/server-regions.hooks";
import { resolvePublicGithubRepositoryServerFn } from "#/modules/github/github.functions";
import { imageHttpPortServerFn } from "#/modules/onboarding/onboarding.functions";
import type { Intent } from "#/modules/onboarding/intent";

type Panel = { kind: CreatePanel } | { kind: "template-configure"; template: TemplateSpec };

function intentPanel(intent: Intent): CreatePanel | null {
  switch (intent.kind) {
    case "template": return "template";
    case "image": return "image";
    case "repo": return "git";
    case "none": return null;
  }
}
type CreateMode = "project" | "service";

function pickerPresentation(panel: Panel, mode: CreateMode) {
  if (panel.kind === "git") {
    return {
      title: "GitHub repository",
      ariaLabel: "Search GitHub repositories",
      placeholder: "Search repositories or paste a GitHub URL…",
    };
  }
  if (panel.kind === "template") {
    return {
      title: "Template",
      ariaLabel: "Search templates",
      placeholder: "Search apps and databases…",
    };
  }
  return {
    title: mode === "project" ? "Add your app" : "Create",
    ariaLabel: "Choose a source",
    placeholder: "Choose a source…",
  };
}

type ProjectCommandProps = {
  mode?: "project";
  organizationSlug: string;
  initialPanel?: CreatePanel;
  /** What a Deploy link asked for: its picker opens on it. */
  intent?: Intent;
  /** Onboarding stages the intent without asking where it can, and lands on the canvas. */
  onboarding?: boolean;
};

type ServiceCommandProps = {
  mode: "service";
  organizationSlug: string;
  projectSlug: string;
  environmentSlug: string;
  canvasPosition: {
    x: number;
    y: number;
  };
  canvasGroupId?: string | null;
  initialPanel?: CreatePanel;
  /** `stillHere` is false once the user moved on: close up, but don't take them anywhere. */
  onCreated: (created: CreatedService, stillHere: boolean) => void | Promise<void>;
  onCreateVolume: () => void;
  onCreateConfig: () => void;
  /** Says when a create starts and ends, so the dialog around it can stay open meanwhile. */
  onPendingChange?: (pending: boolean) => void;
};

type ServiceCreateCommandProps = ProjectCommandProps | ServiceCommandProps;

type RootPanelProps = {
  mode: CreateMode;
  emptyProject: boolean;
  organizationSlug: string;
  onSelectItem: (item: CreateMenuItem) => void;
  isPending: boolean;
};

function RootPanel({ mode, emptyProject, organizationSlug, onSelectItem, isPending }: RootPanelProps) {
  const { queryClient, sessionId } = useCollectionScope();
  const [chosen, setChosen] = useState<CreateMenuItem["id"] | null>(null);
  // "GitHub repository" is one tap away: its picker opens with repositories already read.
  useEffect(() => {
    preloadGithubRepos({ queryClient, sessionId, organizationSlug });
  }, [queryClient, sessionId, organizationSlug]);
  const items = getCreateMenuItems({ includeEmptyProject: emptyProject }).filter(({ id, panel }) =>
    mode === "service" || panel || id === "empty-project",
  );
  return (
    <CommandGroup>
      {items.map(
        (item) => (
          <CommandItem
            key={item.id}
            value={item.label}
            keywords={["create", mode]}
            disabled={isPending}
            onSelect={() => {
              setChosen(item.id);
              onSelectItem(item);
            }}
          >
            <item.icon />
            <span>{item.label}</span>
            {item.panel ? (
              <CommandShortcut>
                <ChevronRightIcon />
              </CommandShortcut>
            ) : isPending && item.id === chosen ? (
              <CommandShortcut>
                <Spinner />
              </CommandShortcut>
            ) : null}
          </CommandItem>
        ),
      )}
    </CommandGroup>
  );
}

type SealingBlock = { message: string } | null;

/**
 * Why a template can't be added yet: its secrets are sealed to the Cluster's key. With no Server yet they wait as Pending
 * until Deploy, but a Server that lost the key must get it back first.
 */
function useSealingBlock(organizationSlug: string): SealingBlock {
  const { data, isError } = useQuery({
    ...sealingQueryOptions(organizationSlug),
    refetchInterval: (query) => (query.state.data?.sealing.state === "ready" ? false : 5_000),
  });
  if (isError) return { message: "Couldn't check your servers. Try again." };
  if (data === undefined) return { message: "Checking your servers…" };
  return "awaitsRecovery" in data.sealing ? { message: "Run ployz recover on a server first." } : null;
}

function TemplateOption({
  template,
  disabled,
  onSelect,
  onCustomize,
}: {
  template: CatalogTemplate;
  disabled: boolean | "blocked";
  onSelect: () => void;
  onCustomize: () => void;
}) {
  return (
    <CommandItem
      key={template.id}
      value={template.name}
      keywords={[template.id, template.category, template.description]}
      disabled={disabled !== false}
      onSelect={onSelect}
      className="flex items-center justify-between gap-2"
    >
      <div className="flex min-w-0 flex-1 items-center gap-2">
        {template.iconUrl ? <img src={template.iconUrl} alt="" className="size-4 shrink-0" /> : <BlocksIcon className="shrink-0" />}
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-1.5">
            <span className="truncate">{template.name}</span>
            {template.appVersion ? (
              <span className="shrink-0 font-mono text-xs text-muted-foreground">{template.appVersion}</span>
            ) : null}
          </div>
          <p className="truncate text-xs text-muted-foreground">{template.description}</p>
        </div>
      </div>
      {disabled === "blocked" ? null : <Button
        type="button"
        variant="ghost"
        size="sm"
        aria-label={`Customize ${template.name}`}
        className="h-7 shrink-0 px-2 text-xs text-muted-foreground hover:text-foreground"
        disabled={disabled}
        onPointerDown={(event) => event.stopPropagation()}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " ") event.stopPropagation();
        }}
        onClick={(event) => {
          event.stopPropagation();
          onCustomize();
        }}
      >
        Customize
      </Button>}
    </CommandItem>
  );
}

function TemplatePanel({
  disabled,
  blocked,
  onSelectTemplate,
  onCustomizeTemplate,
}: {
  disabled: boolean;
  blocked: SealingBlock;
  onSelectTemplate: (template: TemplateSpec) => void;
  onCustomizeTemplate: (template: TemplateSpec) => void;
}) {
  const queryClient = useQueryClient();
  const { data, isLoading, isError } = useQuery(catalogTemplatesOptions());
  const [picking, setPicking] = useState<string | null>(null);
  const unavailable = blocked !== null ? "blocked" : disabled || picking !== null;

  if (isLoading) {
    return (
      <div className="flex items-center justify-center gap-2 py-6 text-sm text-muted-foreground">
        <Spinner />
        <span>Loading templates…</span>
      </div>
    );
  }
  if (isError || !data?.ok) {
    return (
      <div className="px-2 py-4 text-center text-sm text-muted-foreground">
        {data && !data.ok ? data.message : "Couldn’t load templates. Try again."}
      </div>
    );
  }

  const templates = data.value;
  const apps = templates.filter((template) => template.category !== "database");
  const databases = templates.filter((template) => template.category === "database");

  // The index lists templates; a spec is fetched only once a person picks one.
  const pick = (template: CatalogTemplate, customize: boolean) => {
    setPicking(template.id);
    void queryClient.fetchQuery(templateSpecOptions(template.id)).then(
      (result) => {
        if (!result.ok) {
          toast.error(result.message);
        } else if (customize || requiresConfigureForm(result.value)) {
          onCustomizeTemplate(result.value);
        } else {
          onSelectTemplate(result.value);
        }
      },
      (error: Error) => toast.error(toErrorMessage(error, "Can’t reach the template catalog. Try again.")),
    ).finally(() => setPicking(null));
  };

  return (
    <>
      {blocked ? (
        <p className="px-2 py-1 text-xs text-muted-foreground">{blocked.message}</p>
      ) : null}
      <CommandEmpty>No matching templates.</CommandEmpty>
      {[{ heading: "Apps", list: apps }, { heading: "Databases", list: databases }].map(({ heading, list }) =>
        list.length > 0 ? (
          <CommandGroup key={heading} heading={heading}>
            {list.map((template) => (
              <TemplateOption
                key={template.id}
                template={template}
                disabled={unavailable}
                onSelect={() => pick(template, false)}
                onCustomize={() => pick(template, true)}
              />
            ))}
          </CommandGroup>
        ) : null)}
    </>
  );
}

type CreationTarget = {
  projectSlug: string;
  environmentSlug: string;
  environmentId: string;
  canvasPosition: { x: number; y: number };
  canvasGroupId?: string | null;
};

function useServiceCreateActions({
  props,
  setPanel,
  setQuery,
}: {
  props: ServiceCreateCommandProps;
  setPanel: (panel: Panel) => void;
  setQuery: (query: string) => void;
}) {
  const collectionScope = useCollectionScope();
  const navigate = useNavigate();
  const markHere = useStillHere();
  const landsOnCanvas = props.mode !== "service" && props.onboarding === true;
  const createStoreService = useCreateStoreService(props.organizationSlug);
  const installTemplate = useInstallTemplate(props.organizationSlug);
  // Holds the project a failed command already created, so any retry, from any panel, reuses it.
  const createdProjectRef = useRef<CreationTarget | null>(null);
  const storeWriter = useStoreWriter(props.organizationSlug);
  // A new Project's Environment starts where the Cluster's first Server is, so a new Project waits for the Servers.
  const { settled, region } = useNewEnvironmentRegion(props.organizationSlug);
  // The ref guards re-entry (two clicks in one tick); the state only renders it.
  const creatingRef = useRef(false);
  const [creating, setCreating] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);

  function resetPanelState() {
    setQuery("");
    setFailure(null);
  }

  function setActivePanel(nextPanel: CreatePanel) {
    resetPanelState();
    setPanel({ kind: nextPanel });
  }

  function openTemplateConfigure(template: TemplateSpec) {
    resetPanelState();
    setPanel({ kind: "template-configure", template });
  }

  async function whileCreating(action: () => Promise<void>) {
    if (creatingRef.current) return;
    creatingRef.current = true;
    setCreating(true);
    if (props.mode === "service") props.onPendingChange?.(true);
    setFailure(null);
    try {
      await action();
      createdProjectRef.current = null;
    } catch (error) {
      setFailure(error);
    } finally {
      creatingRef.current = false;
      setCreating(false);
      if (props.mode === "service") props.onPendingChange?.(false);
    }
  }

  async function serviceModeTarget(props: ServiceCommandProps): Promise<CreationTarget> {
    const listed = await fetchStoreView(props.organizationSlug, collectionScope, environmentsQuery(props.projectSlug));
    const environment = listed.environments.find((row) => row.name === props.environmentSlug);
    if (!environment) throw new Error("Environment not found");
    return { projectSlug: props.projectSlug, environmentSlug: environment.name, environmentId: environment.id,
      canvasPosition: props.canvasPosition, canvasGroupId: props.canvasGroupId ?? null };
  }

  /**
   * A new Project whose Default Environment takes the first Service: named after that Service's repository or image,
   * else like `brave-otter`.
   */
  async function createProjectTarget(source?: NewServiceSource): Promise<CreationTarget> {
    const made = createdProjectRef.current ?? await (async (): Promise<CreationTarget> => {
      const id = crypto.randomUUID();
      const environment = crypto.randomUUID();
      const name = source?.type === "git" || source?.type === "image"
        ? newProjectName(source, (await fetchStoreView(props.organizationSlug, collectionScope, projectsQuery())).projects)
        : randomName();
      const create = { command: "create_project", id, name, default_environment: environment } as const;
      const written = await storeWriter.commit(region === null ? create : { ...create, region });
      if (written.written !== "project") throw new Error("The Store didn't create the project.");
      return { projectSlug: written.project.name, environmentSlug: written.environment.name,
        environmentId: written.environment.id, canvasPosition: { x: 0, y: 0 } };
    })();
    createdProjectRef.current = made;
    return made;
  }

  async function navigateToEnvironment(target: CreationTarget) {
    await navigate({
      replace: landsOnCanvas,
      to: ENVIRONMENT_INDEX_ROUTE_TO,
      params: {
        organizationSlug: props.organizationSlug,
        projectSlug: target.projectSlug,
        environmentSlug: target.environmentSlug,
      },
      search: {},
    });
  }

  const createInTarget = (
    source: NewServiceSource | undefined,
    kind: "service" | "template",
    create: (placement: NewServicePlacement) => CreatedService | Promise<CreatedService>,
  ) =>
    whileCreating(async () => {
      const stillHere = markHere();
      const target = props.mode === "service" ? await serviceModeTarget(props) : await createProjectTarget(source);
      const created = await create({
        store: { project: target.projectSlug, environment: target.environmentSlug },
        environmentId: target.environmentId,
        position: target.canvasPosition,
        groupId: target.canvasGroupId ?? null,
      });
      if (props.mode === "service") {
        // Someone who navigated away while it saved stays there; the service still lands on the canvas.
        await props.onCreated(created, stillHere());
        return;
      }
      if (kind === "service") showRefusalInline(created.persisted);
      // A new Project's canvas has nothing cached to show the Service in before the Store has it.
      try {
        await created.persisted;
      } catch (error) {
        if (!isUnauthorized(error)) {
          toast.error(`${target.projectSlug} was created, but its ${kind} wasn’t added. Add it from the canvas.`,
            { description: toErrorMessage(error, "Ployz Cloud couldn’t save it.") });
        }
        if (stillHere()) await navigateToEnvironment(target);
        return;
      }
      if (!stillHere()) return;
      if (created.grouped || landsOnCanvas) {
        await navigateToEnvironment(target);
        return;
      }
      await navigate({
        to: ENVIRONMENT_SERVICE_ROUTE_TO,
        params: { organizationSlug: props.organizationSlug, projectSlug: target.projectSlug, environmentSlug: target.environmentSlug,
          serviceId: created.service.id },
        search: {},
      });
    });

  /** Onboarding gives an image that says which port it serves a generated domain, as a template's gets. */
  async function createImageWithDomain(placement: NewServicePlacement, image: string): Promise<CreatedService> {
    const port = await imageHttpPortServerFn({ data: { image } }).catch(() => null);
    const created = createStoreService(placement, { type: "image", image });
    const service = created.service.name;
    if (port === null || service === undefined) return created;
    return { ...created, persisted: created.persisted.then(() =>
      storeWriter.commit({ command: "add_domain", environment: placement.store, service, hostname: null, port })) };
  }

  const createServiceFromSource = (source: NewServiceSource) =>
    createInTarget(source, "service", (placement) => landsOnCanvas && source.type === "image"
      ? createImageWithDomain(placement, source.image)
      : createStoreService(placement, source));
  const createTemplate = (template: TemplateSpec, submission?: TemplateConfigureSubmission) =>
    createInTarget(undefined, "template", (placement) =>
      installTemplate({
        template,
        target: placement,
        name: submission?.name,
        inputs: submission?.inputs,
        secretInputs: submission?.secretInputs,
        domains: submission?.domains,
        showRefusalInline: props.mode !== "service",
      }),
    );

  function selectCreateItem({ id, panel }: CreateMenuItem) {
    if (panel) {
      setActivePanel(panel);
      return;
    }
    if (id === "empty-service") {
      void createServiceFromSource({ type: "empty" });
      return;
    }
    if (id === "volume") {
      // Only the canvas offers a Volume, and it places one itself.
      if (props.mode === "service") props.onCreateVolume();
      return;
    }
    if (id === "config") {
      if (props.mode === "service") props.onCreateConfig();
      return;
    }

    void whileCreating(() => createProjectTarget().then(navigateToEnvironment));
  }

  return {
    error: failure,
    isPending: creating || (props.mode !== "service" && !settled),
    selectCreateItem,
    setActivePanel,
    openTemplateConfigure,
    createServiceFromSource,
    createTemplate,
  };
}

export function ServiceCreateCommand(props: ServiceCreateCommandProps) {
  const mode: CreateMode = props.mode === "service" ? "service" : "project";
  const intent: Intent = props.mode === "service" ? { kind: "none" } : props.intent ?? { kind: "none" };
  const onboarding = props.mode !== "service" && props.onboarding === true;
  const [linkedTemplate, setLinkedTemplate] = useState(intent.kind === "template" ? intent.template : undefined);
  const [panel, setPanel] = useState<Panel>({ kind: intentPanel(intent) ?? props.initialPanel ?? "root" });
  const [query, setQuery] = useState(intent.kind === "repo" ? intent.repo : "");
  const presentation = pickerPresentation(panel, mode);
  const sealingBlocked = useSealingBlock(props.organizationSlug);
  const {
    error,
    isPending,
    selectCreateItem,
    setActivePanel,
    openTemplateConfigure,
    createServiceFromSource,
    createTemplate,
  } = useServiceCreateActions({ props, setPanel, setQuery });
  const queryClient = useQueryClient();
  const catalog = useCatalogTemplates();
  const [switchingVariant, setSwitchingVariant] = useState(false);
  const panelRef = useRef(panel);
  panelRef.current = panel;
  const { data: linked } = useQuery({
    ...templateSpecOptions(linkedTemplate ?? ""),
    enabled: linkedTemplate !== undefined,
  });
  // Onboarding stages what the link asked for without asking: a template unless it needs an answer, an image, a public
  // repository. Anything it can't stage opens its picker, where a template asks or GitHub connects.
  const [staging, setStaging] = useState(onboarding && intent.kind !== "none");
  const staged = useRef(false);
  useEffect(() => {
    if (linkedTemplate === undefined || linked === undefined || (onboarding && isPending) || staged.current) return;
    staged.current = true;
    setLinkedTemplate(undefined);
    if (!linked.ok) {
      setStaging(false);
      toast.error(linked.message);
    } else if (onboarding && !requiresConfigureForm(linked.value)) {
      void createTemplate(linked.value).finally(() => setStaging(false));
    } else {
      setStaging(false);
      openTemplateConfigure(linked.value);
    }
  }, [linkedTemplate, linked, openTemplateConfigure, onboarding, isPending, createTemplate]);
  useEffect(() => {
    if (!onboarding || isPending || staged.current) return;
    if (intent.kind === "image") {
      staged.current = true;
      void createServiceFromSource({ type: "image", image: intent.image }).finally(() => setStaging(false));
    }
    if (intent.kind === "repo") {
      staged.current = true;
      void resolvePublicGithubRepositoryServerFn({ data: { repository: intent.repo } })
        .then(({ fullName, defaultBranch }) => createServiceFromSource({ type: "git", repository: fullName, branch: defaultBranch }))
        .catch(() => undefined)
        .finally(() => setStaging(false));
    }
  }, [onboarding, isPending, intent, createServiceFromSource]);

  if (staging) {
    const name = intent.kind === "template" ? (linked?.ok ? linked.value.name : intent.template)
      : intent.kind === "image" ? intent.image : intent.kind === "repo" ? intent.repo : "";
    return (
      <p role="status" className="flex min-w-0 items-center gap-2 text-sm text-muted-foreground">
        <Spinner className="shrink-0" />
        <span className="truncate">Setting up {name}…</span>
      </p>
    );
  }

  return (
    <div
      className="flex w-full min-w-0 flex-col gap-2"
      onKeyDownCapture={(event) => {
        if (panel.kind === "root" || event.key !== "Escape" || !(event.target instanceof Node && event.currentTarget.contains(event.target))) {
          return;
        }
        if (panel.kind === "template-configure" && document.querySelector('[role="listbox"]')) {
          return;
        }

        event.preventDefault();
        event.stopPropagation();
        setActivePanel(panel.kind === "template-configure" ? "template" : "root");
      }}
    >
      {error ? (
        <Alert variant="destructive">
          <AlertTitle>
            {mode === "service"
              ? "Couldn’t create service"
              : "Couldn’t create project"}
          </AlertTitle>
          <AlertDescription>
            {toErrorMessage(error, mode === "service" ? "Check the selected source and try again." : "Try again.")}
          </AlertDescription>
        </Alert>
      ) : null}

      {panel.kind === "image" ? (
        <ImageSelector
          disabled={isPending}
          initialImage={intent.kind === "image" ? intent.image : undefined}
          onBack={() => setActivePanel("root")}
          onSelectImage={(image) => {
            void createServiceFromSource({ type: "image", image });
          }}
        />
      ) : panel.kind === "template-configure" ? (
        <TemplateConfigureForm
          key={`${panel.template.id}:${panel.template.variant ?? ""}`}
          template={panel.template}
          variants={catalog?.find((entry) => entry.id === panel.template.id)?.variants}
          disabled={isPending || switchingVariant}
          blocked={sealingBlocked?.message ?? null}
          onBack={() => setActivePanel("template")}
          onVariantChange={(variant) => {
            const id = panel.template.id;
            if (id === undefined) return;
            const asked = panel;
            setSwitchingVariant(true);
            void queryClient.fetchQuery(templateSpecOptions(id, variant)).then(
              (result) => {
                if (panelRef.current !== asked) return;
                if (result.ok) openTemplateConfigure(result.value);
                else toast.error(result.message);
              },
              (error: Error) => toast.error(toErrorMessage(error, "Can’t reach the template catalog. Try again.")),
            ).finally(() => setSwitchingVariant(false));
          }}
          onSubmit={(submission) => {
            void createTemplate(panel.template, submission);
          }}
        />
      ) : (
      <SourcePickerLayout title={onboarding ? null : presentation.title}>
      <Command key={panel.kind} shouldFilter={panel.kind === "root" || panel.kind === "template"} className="gap-3 p-0">
        <SourcePickerInput
            onBack={
              panel.kind !== "root"
                ? () => setActivePanel("root")
                : undefined
            }
            disabled={isPending}
          >
            <CommandPrimitive.Input asChild value={query} onValueChange={setQuery}>
              <InputGroupInput
                autoFocus
                aria-label={presentation.ariaLabel}
                placeholder={presentation.placeholder}
                disabled={isPending}
              />
            </CommandPrimitive.Input>
        </SourcePickerInput>
        <CommandList className={panel.kind === "template" ? "max-h-[400px]" : undefined}>
          {panel.kind === "root" ? (
            <RootPanel
              mode={mode}
              emptyProject={mode === "project" && !onboarding}
              organizationSlug={props.organizationSlug}
              onSelectItem={selectCreateItem}
              isPending={isPending}
            />
          ) : null}
          {panel.kind === "git" ? (
            <GitRepoSelector
              organizationSlug={props.organizationSlug}
              query={query}
              disabled={isPending}
              onSelectRepo={({ fullName, defaultBranch }) => {
                void createServiceFromSource({ type: "git", repository: fullName, branch: defaultBranch });
              }}
            />
          ) : null}
          {panel.kind === "template" ? (
            <TemplatePanel
              disabled={isPending}
              blocked={sealingBlocked}
              onSelectTemplate={(template) => void createTemplate(template)}
              onCustomizeTemplate={openTemplateConfigure}
            />
          ) : null}
          {panel.kind === "git" ? (
            <Suspense>
              <GitRepoSelectorFooter organizationSlug={props.organizationSlug} />
            </Suspense>
          ) : null}
        </CommandList>
      </Command>
      </SourcePickerLayout>
      )}
    </div>
  );
}
