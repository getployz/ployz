import { useCollectionScope } from "#/collections/use-collection-scope";
import { useStillHere } from "#/hooks/use-still-here";
import { preloadGithubRepos } from "#/modules/github/github.collection";
import { Suspense, useEffect, useRef, useState } from "react";
import { Command as CommandPrimitive } from "cmdk";
import { useQuery } from "@tanstack/react-query";
import { sealingQueryOptions } from "#/modules/sealing/sealing.queries";
import { ChevronRightIcon } from "lucide-react";
import { useNavigate } from "@tanstack/react-router";
import { toast } from "sonner";
import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { InputGroupInput } from "#/components/ui/input-group";
import { SourcePickerInput, SourcePickerLayout } from "./source-picker-layout";
import {
  Command,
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
import { DATABASE_LOGOS } from "./database-logos";
import { Spinner } from "#/components/ui/spinner";
import { isUnauthorized, toErrorMessage } from "#/lib/error-message";
import {
  ENVIRONMENT_INDEX_ROUTE_TO,
  ENVIRONMENT_SERVICE_ROUTE_TO,
} from "#/lib/environment-routes";
import {
  type CreatedService,
  type NewServicePlacement,
  useCreateStoreDatabase,
  useCreateStoreService,
} from "./useServiceCreator";
import { DATABASE_PRESETS, type DatabasePreset } from "#/modules/config-store/database-presets";
import { newProjectName, randomName, type NewServiceSource } from "#/modules/config-store/store-services";
import { environmentsQuery, fetchStoreView, projectsQuery } from "#/modules/config-store/store-view.queries";
import { showRefusalInline, useStoreWriter } from "#/modules/config-store/store-write";
import { useNewEnvironmentRegion } from "#/modules/machines/server-regions.hooks";

type Panel = { kind: CreatePanel };
type CreateMode = "project" | "service";

function pickerPresentation(panel: Panel, mode: CreateMode) {
  if (panel.kind === "git") {
    return {
      title: "GitHub repository",
      ariaLabel: "Search GitHub repositories",
      placeholder: "Search repositories or paste a GitHub URL…",
    };
  }
  if (panel.kind === "database") {
    return {
      title: "Database",
      ariaLabel: "Choose a database",
      placeholder: "Choose a database…",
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
  organizationSlug: string;
  onSelectItem: (item: CreateMenuItem) => void;
  isPending: boolean;
};

function RootPanel({ mode, organizationSlug, onSelectItem, isPending }: RootPanelProps) {
  const { queryClient, sessionId } = useCollectionScope();
  const [chosen, setChosen] = useState<CreateMenuItem["id"] | null>(null);
  // "GitHub repository" is one tap away: its picker opens with repositories already read.
  useEffect(() => {
    preloadGithubRepos({ queryClient, sessionId, organizationSlug });
  }, [queryClient, sessionId, organizationSlug]);
  const items = getCreateMenuItems({ includeEmptyProject: mode === "project" }).filter(({ id, panel }) =>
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

/** Why a database can't be added yet: its password is sealed to the Cluster's key, which a Server holds. */
function useSealingBlock(organizationSlug: string) {
  const { data, isError } = useQuery(sealingQueryOptions(organizationSlug));
  if (isError) return "Couldn't check your servers. Try again.";
  if (data === undefined) return "Checking your servers…";
  if (data.sealing.state === "ready") return null;
  return "awaitsRecovery" in data.sealing ? "Run ployz recover on a server first." : "Add a server first.";
}

function DatabasePanel({ organizationSlug, disabled, onSelectPreset }: {
  organizationSlug: string; disabled: boolean; onSelectPreset: (preset: DatabasePreset) => void;
}) {
  const blocked = useSealingBlock(organizationSlug);
  return (
    <CommandGroup heading={blocked ?? undefined}>
      {DATABASE_PRESETS.map((preset) => {
        const Logo = DATABASE_LOGOS[preset.id];
        return (
          <CommandItem key={preset.id} value={preset.label} disabled={disabled || blocked !== null} onSelect={() => onSelectPreset(preset)}>
            <Logo />
            <span>{preset.label}</span>
          </CommandItem>
        );
      })}
    </CommandGroup>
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
  const createStoreService = useCreateStoreService(props.organizationSlug);
  const createStoreDatabase = useCreateStoreDatabase(props.organizationSlug);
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
      to: ENVIRONMENT_INDEX_ROUTE_TO,
      params: {
        organizationSlug: props.organizationSlug,
        projectSlug: target.projectSlug,
        environmentSlug: target.environmentSlug,
      },
      search: (prev) => prev,
    });
  }

  const createInTarget = (
    source: NewServiceSource | undefined,
    kind: "service" | "database",
    create: (placement: NewServicePlacement) => CreatedService,
  ) =>
    whileCreating(async () => {
      const stillHere = markHere();
      const target = props.mode === "service" ? await serviceModeTarget(props) : await createProjectTarget(source);
      const created = create({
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
      showRefusalInline(created.persisted);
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
      await navigate({
        to: ENVIRONMENT_SERVICE_ROUTE_TO,
        params: { organizationSlug: props.organizationSlug, projectSlug: target.projectSlug, environmentSlug: target.environmentSlug,
          serviceId: created.service.id },
        search: (prev) => prev,
      });
    });

  const createServiceFromSource = (source: NewServiceSource) =>
    createInTarget(source, "service", (placement) => createStoreService(placement, source));
  const createDatabase = (preset: DatabasePreset) =>
    createInTarget(undefined, "database", (placement) => createStoreDatabase(placement, preset));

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
    createServiceFromSource,
    createDatabase,
  };
}

export function ServiceCreateCommand(props: ServiceCreateCommandProps) {
  const mode: CreateMode = props.mode === "service" ? "service" : "project";
  const [panel, setPanel] = useState<Panel>({ kind: props.initialPanel ?? "root" });
  const [query, setQuery] = useState("");
  const presentation = pickerPresentation(panel, mode);
  const {
    error,
    isPending,
    selectCreateItem,
    setActivePanel,
    createServiceFromSource,
    createDatabase,
  } = useServiceCreateActions({ props, setPanel, setQuery });

  return (
    <div
      className="flex w-full min-w-0 flex-col gap-2"
      onKeyDownCapture={(event) => {
        if (panel.kind === "root" || event.key !== "Escape") {
          return;
        }

        event.preventDefault();
        event.stopPropagation();
        setActivePanel("root");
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
          onBack={() => setActivePanel("root")}
          onSelectImage={(image) => {
            void createServiceFromSource({ type: "image", image });
          }}
        />
      ) : (
      <SourcePickerLayout title={presentation.title}>
      <Command key={panel.kind} shouldFilter={panel.kind === "root" || panel.kind === "database"} className="gap-3 p-0">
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
        <CommandList>
          {panel.kind === "root" ? (
            <RootPanel
              mode={mode}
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
          {panel.kind === "database" ? (
            <DatabasePanel organizationSlug={props.organizationSlug} disabled={isPending} onSelectPreset={(preset) => void createDatabase(preset)} />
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
