import { Schema } from "effect";
import { ClusterName, RenameClusterInput } from "#/modules/cluster-name/cluster-name";
import { SetUpCloudflareInput, SwitchDoorsInput } from "#/modules/ingress/doors";
import { DOORS_WANTS } from "#/modules/ingress/doors.states";
import { PRIVATE_ACCESS_WANTS, SetPrivateAccessInput } from "#/modules/private-access/private-access";
import { RemoveServerInput, ForgetServerInput, ForgetServersInput } from "#/modules/machines/machine-removal";
import { RemoveNamespaceInput } from "#/modules/machines/namespace-cleanup";
import { RequestServerDrainInput } from "#/modules/machines/server-drain";
import { RegionSchema } from "#/modules/machines/server-region-rules";
import { BuildConcurrencyChangeSchema, RequestServerPolicyChangeInput } from "#/modules/machines/server-policy";
import { CleanNamespace, DrainServer, ForgetServer, ForgetServers, RemoveServer, SetUpCloudflare, UpgradeServer, VOLUME_RUN_BODIES } from "#/modules/operations/cli-wire";
import { RequestServerUpgradeInput } from "#/modules/server-upgrade/server-upgrade";
import { DeleteCopyInput, StageRestoreInput } from "#/modules/volume-placement/volume-placement";
import { ResizeVolumeInput } from "#/modules/volume-run/resize";
import { VolumeInput } from "#/modules/volume-run/volume-run";
import { MoveServiceInput } from "#/modules/service-move/service-move";
import { ActServiceInput } from "#/modules/service-act/service-act";
import { BackUpVolumeInput } from "#/modules/backups/backups";

/** How one surface carries an option: the field (or fields, together) that holds it, or why it has none. */
type Carried = { readonly via: string | readonly [string, ...string[]] } | { readonly omitted: string };
type Absent = { readonly absent: string };
type Carries<O extends string> = { readonly [K in O]: Carried };

type Struct = Schema.Struct<Schema.Struct.Fields>;
type Surfaces<O extends string> = {
  /** `ployz` through `/api/cli`: `:id` is the route's id segment, the rest are body fields. */
  readonly cli: { readonly route: string; readonly body: Struct | null; readonly unkeyed?: Readonly<Record<string, string>>; readonly options: Carries<O> } | Absent;
  readonly agent: { readonly tool: string; readonly selects?: string; readonly unkeyed?: string; readonly options: Carries<O> } | Absent;
  /** The dashboard's server fn and the input it validates. `ungated` says why it skips the approval gate. */
  readonly ui: { readonly fn: string; readonly input: Struct; readonly ungated?: string; readonly unkeyed?: string; readonly options: Carries<O> } | Absent;
};

type Operation<F extends Schema.Struct.Fields> = {
  readonly options: Schema.Struct<F>;
  readonly surfaces: Surfaces<Extract<keyof F, string>>;
};

const operation = <F extends Schema.Struct.Fields>(definition: Operation<F>) => definition;

const Name = Schema.NonEmptyString;
const Names = Schema.Array(Schema.NonEmptyString);
const Seconds = Schema.Int;
const Bytes = Schema.Int;

const CLI_FOLLOWS = { omitted: "The CLI follows the run itself." } as const;
const UI_FOLLOWS = { omitted: "The page follows the run live." } as const;
const CLI_APPROVAL = { omitted: "The CLI asks for an approval, which shows the loss." } as const;
const AGENT_ENVIRONMENT = { via: ["project", "environment"] } as const;
const AGENT_LOSS = { via: ["accept_volume_loss", "version"] } as const;
const STAGED = { absent: "The dashboard stages it in the Volume's placement, and the deploy runs it." } as const;
const VOLUME_RUNS = "POST volumes/:id/runs";
const SYNC_NOW = "Sync now hands each mirror its next pull while the caller waits and queues nothing, one sync of a Volume at a time; a resend hands the same or a newer one.";

const SERVICE_ACT_SURFACES = {
  cli: { absent: "`ployz service` reaches the Servers through Server Access, not a Cloud run." },
  agentOptions: { service: { via: "service" }, environment: AGENT_ENVIRONMENT, only: { via: "server" }, wait: { via: "wait_seconds" } },
  uiOptions: {
    service: { via: "service" },
    environment: { via: "environmentId" },
    only: { omitted: "The dashboard acts on the Service on every Server." },
    wait: UI_FOLLOWS,
  },
} as const;

const serviceStart = operation({
  options: Schema.Struct({ service: Name, environment: Name, only: Name, wait: Seconds }),
  surfaces: {
    cli: SERVICE_ACT_SURFACES.cli,
    agent: { tool: "service_action", selects: "action", options: SERVICE_ACT_SURFACES.agentOptions },
    ui: { fn: "actServiceServerFn", input: ActServiceInput, options: SERVICE_ACT_SURFACES.uiOptions },
  },
});

const serviceStopping = () =>
  operation({
    options: Schema.Struct({ service: Name, environment: Name, only: Name, wait: Seconds, signal: Name, timeout: Seconds }),
    surfaces: {
      cli: SERVICE_ACT_SURFACES.cli,
      agent: {
        tool: "service_action",
        selects: "action",
        options: {
          ...SERVICE_ACT_SURFACES.agentOptions,
          signal: { omitted: "The agent stops with the Service's own stop signal." },
          timeout: { omitted: "The agent waits the Service's own stop grace period." },
        },
      },
      ui: {
        fn: "actServiceServerFn",
        input: ActServiceInput,
        options: {
          ...SERVICE_ACT_SURFACES.uiOptions,
          signal: { omitted: "The dashboard stops with the stop signal the Service deployed with, set in its settings." },
          timeout: { omitted: "The dashboard waits the stop grace period the Service deployed with, set in its settings." },
        },
      },
    },
  });

/** Every Cloud operation, and how each surface (CLI, agent, dashboard) carries each of its options. Only the parity test reads it. */
export const OPERATION_PARITY = {
  "server.remove": operation({
    options: Schema.Struct({ server: Name, acceptLoss: Names }),
    surfaces: {
      cli: {
        route: "DELETE servers/:id",
        body: RemoveServer,
        options: {
          server: { via: ":id" },
          acceptLoss: { via: "confirm_data_loss" },
        },
      },
      agent: { tool: "server_remove", options: { server: { via: "server" }, acceptLoss: AGENT_LOSS } },
      ui: {
        fn: "removeServerServerFn",
        input: RemoveServerInput,
        ungated: "The human confirms in the page's own dialog.",
        options: { server: { via: "machineId" }, acceptLoss: { via: "confirmDataLoss" } },
      },
    },
  }),
  "server.forget": operation({
    options: Schema.Struct({ server: Name }),
    surfaces: {
      cli: {
        route: "POST servers/:id/forget",
        body: ForgetServer,
        unkeyed: { "POST servers/:id/departed": "It records the Servers the Cluster no longer lists and answers whether Cloud still keeps this one, so a resend comes to the same answer." },
        options: { server: { via: ":id" } },
      },
      agent: { tool: "server_remove", selects: "forget", options: { server: { via: "server" } } },
      ui: { fn: "forgetServerServerFn", input: ForgetServerInput, options: { server: { via: "machineId" } } },
    },
  }),
  "server.drain": operation({
    options: Schema.Struct({ server: Name, wait: Seconds }),
    surfaces: {
      cli: {
        route: "POST servers/:id/drain",
        body: DrainServer,
        options: { server: { via: ":id" }, wait: CLI_FOLLOWS },
      },
      agent: {
        tool: "server_drain",
        options: { server: { via: "server" }, wait: { via: "wait_seconds" } },
      },
      ui: {
        fn: "requestServerDrainServerFn",
        input: RequestServerDrainInput,
        options: { server: { via: "machineId" }, wait: UI_FOLLOWS },
      },
    },
  }),
  "server.upgrade": operation({
    options: Schema.Struct({ server: Name, behind: Schema.Boolean, channel: Name, ingressImage: Name, wait: Seconds }),
    surfaces: {
      cli: {
        route: "POST servers/:id/upgrade",
        body: UpgradeServer,
        options: {
          server: { via: ":id" },
          behind: { omitted: "`server upgrade --all` posts to `POST upgrade-servers`, which takes only the channel and starts the dashboard's Rollout." },
          channel: { via: "channel" },
          ingressImage: { omitted: "Only an upgrade with --context pins the ingress image." },
          wait: CLI_FOLLOWS,
        },
      },
      agent: {
        tool: "server_upgrade",
        options: {
          server: { via: "server" },
          behind: { via: "all" },
          channel: { omitted: "The agent upgrades along the Organization's Release Channel." },
          ingressImage: { omitted: "Only an upgrade with --context pins the ingress image." },
          wait: { via: "wait_seconds" },
        },
      },
      ui: {
        fn: "requestServerUpgradeServerFn",
        input: RequestServerUpgradeInput,
        options: {
          server: { via: "machineId" },
          behind: { via: "machineId" },
          channel: { omitted: "The dashboard upgrades along the Organization's Release Channel." },
          ingressImage: { omitted: "Only an upgrade with --context pins the ingress image." },
          wait: UI_FOLLOWS,
        },
      },
    },
  }),
  "server.set": operation({
    options: Schema.Struct({
      server: Name, acceptsBuilds: Schema.Boolean, acceptsServices: Schema.Boolean, acceptsIngress: Schema.Boolean,
      buildConcurrency: BuildConcurrencyChangeSchema,
      region: Schema.NullOr(RegionSchema),
      pool: Schema.NullOr(Schema.NonEmptyString),
      acceptMoves: Schema.Boolean,
    }),
    surfaces: {
      cli: { absent: "`ployz server set`, `--region` included, updates the Server through its own connection, not Cloud." },
      agent: {
        tool: "server_set",
        options: {
          server: { via: "server" },
          acceptsBuilds: { via: "accepts_builds" },
          acceptsServices: { via: "accepts_services" },
          acceptsIngress: { via: "accepts_ingress" },
          buildConcurrency: { via: "build_concurrency" },
          region: { via: "region" },
          pool: { via: "pool" },
          acceptMoves: { via: "accept_moves" },
        },
      },
      ui: {
        fn: "requestServerPolicyChangeServerFn",
        input: RequestServerPolicyChangeInput,
        ungated: "The human is the one changing the Server.",
        unkeyed: "It sets the values the person picked, so a resend sets the same values again.",
        options: {
          server: { via: "machineId" },
          acceptsBuilds: { via: "change" },
          acceptsServices: { via: "change" },
          acceptsIngress: { via: "change" },
          buildConcurrency: { via: "change" },
          region: { via: "change" },
          pool: { via: "change" },
          acceptMoves: { omitted: "The page lists what leaves in its own dialog before it sends the change." },
        },
      },
    },
  }),
  "namespace.clean": operation({
    options: Schema.Struct({ namespace: Name, acceptLoss: Names }),
    surfaces: {
      cli: {
        route: "POST namespaces/:id/clean",
        body: CleanNamespace,
        options: { namespace: { via: ":id" }, acceptLoss: CLI_APPROVAL },
      },
      agent: { tool: "server_clean", options: { namespace: { via: "leftover" }, acceptLoss: AGENT_LOSS } },
      ui: {
        fn: "removeNamespaceServerFn",
        input: RemoveNamespaceInput,
        ungated: "The human confirms in the page's own dialog.",
        unkeyed: "It removes the Namespace while the dialog waits and queues nothing, so a resend finds nothing left to remove.",
        options: { namespace: { via: "namespace" }, acceptLoss: { via: "confirmDataLoss" } },
      },
    },
  }),
  "volume.mirror": operation({
    options: Schema.Struct({ volume: Name, environment: Name, to: Name, wait: Seconds }),
    surfaces: {
      cli: {
        route: VOLUME_RUNS,
        body: VOLUME_RUN_BODIES.mirror,
        options: { volume: { via: ":id" }, environment: { via: "environment" }, to: { via: "to" }, wait: CLI_FOLLOWS },
      },
      agent: {
        tool: "volume_mirror",
        options: { volume: { via: "volume" }, environment: AGENT_ENVIRONMENT, to: { via: "server" }, wait: { via: "wait_seconds" } },
      },
      ui: STAGED,
    },
  }),
  "volume.sync": operation({
    options: Schema.Struct({ volume: Name, environment: Name, full: Schema.Boolean, wait: Seconds }),
    surfaces: {
      cli: {
        route: VOLUME_RUNS,
        body: VOLUME_RUN_BODIES.sync,
        unkeyed: { "POST volumes/:id/sync": SYNC_NOW },
        options: { volume: { via: ":id" }, environment: { via: "environment" }, full: { via: "full" }, wait: CLI_FOLLOWS },
      },
      agent: {
        tool: "volume_mirror",
        unkeyed: SYNC_NOW,
        options: { volume: { via: "volume" }, environment: AGENT_ENVIRONMENT, full: { via: "full" }, wait: { via: "wait_seconds" } },
      },
      ui: {
        fn: "refreshMirrorServerFn",
        input: VolumeInput,
        unkeyed: SYNC_NOW,
        options: {
          volume: { via: "volumeId" },
          environment: { via: "environment" },
          full: { omitted: "Sync now sends only what changed; a clean full send is a CLI or agent call." },
          wait: UI_FOLLOWS,
        },
      },
    },
  }),
  "volume.move": operation({
    options: Schema.Struct({ volume: Name, environment: Name, to: Name, wait: Seconds }),
    surfaces: {
      cli: {
        route: VOLUME_RUNS,
        body: VOLUME_RUN_BODIES.move,
        options: { volume: { via: ":id" }, environment: { via: "environment" }, to: { via: "to" }, wait: CLI_FOLLOWS },
      },
      agent: {
        tool: "volume_move",
        options: { volume: { via: "volume" }, environment: AGENT_ENVIRONMENT, to: { via: "to" }, wait: { via: "wait_seconds" } },
      },
      ui: STAGED,
    },
  }),
  "volume.release": operation({
    options: Schema.Struct({ volume: Name, environment: Name, acceptLoss: Names, wait: Seconds }),
    surfaces: {
      cli: {
        route: VOLUME_RUNS,
        body: VOLUME_RUN_BODIES.release,
        options: { volume: { via: ":id" }, environment: { via: "environment" }, acceptLoss: CLI_APPROVAL, wait: CLI_FOLLOWS },
      },
      agent: {
        tool: "volume_release",
        options: { volume: { via: "volume" }, environment: AGENT_ENVIRONMENT, acceptLoss: AGENT_LOSS, wait: { via: "wait_seconds" } },
      },
      ui: { absent: "The dashboard has no release control." },
    },
  }),
  "volume.remove_mirror": operation({
    options: Schema.Struct({ volume: Name, environment: Name, slot: Name, confirmName: Name, ifOldCopy: Schema.Boolean, acceptLoss: Names }),
    surfaces: {
      cli: {
        route: VOLUME_RUNS,
        body: VOLUME_RUN_BODIES.delete_mirror,
        unkeyed: { "POST volume-leftovers/:id/rm": "It deletes only the copy its confirm names, so a resend finds that copy gone or its delete holding the Volume, and is refused." },
        options: { volume: { via: ":id" }, environment: { via: "environment" }, slot: { via: "slot" }, confirmName: { via: "confirm" }, ifOldCopy: { via: "kind" }, acceptLoss: CLI_APPROVAL },
      },
      agent: {
        tool: "volume_mirror",
        selects: "remove",
        options: {
          volume: { via: "volume" },
          environment: AGENT_ENVIRONMENT,
          slot: { omitted: "The agent removes the Volume's mirror and never names an old copy." },
          confirmName: { omitted: "accept_volume_loss binds the loss instead of a typed name." },
          ifOldCopy: { omitted: "The agent removes the Volume's mirror and never names an old copy." },
          acceptLoss: AGENT_LOSS,
        },
      },
      ui: {
        fn: "deleteCopyServerFn",
        input: DeleteCopyInput,
        ungated: "The human confirms in the page's own dialog.",
        unkeyed: "It deletes only the copy the dialog showed, so a resend finds that copy gone or its delete holding the Volume, and is refused.",
        options: {
          volume: { via: "volumeId" },
          environment: { via: "environment" },
          slot: { via: "server" },
          confirmName: { omitted: "The page's own dialog confirms." },
          ifOldCopy: { omitted: "The page deletes only an old copy, so Cloud always admits it as one." },
          // The copy the dialog showed, which Cloud deletes only while its Server still reports it.
          acceptLoss: { via: "copy" },
        },
      },
    },
  }),
  "volume.restore": operation({
    options: Schema.Struct({ volume: Name, environment: Name, from: Name, wait: Seconds }),
    surfaces: {
      cli: {
        route: VOLUME_RUNS,
        body: VOLUME_RUN_BODIES.restore,
        options: { volume: { via: ":id" }, environment: { via: "environment" }, from: { via: "from" }, wait: CLI_FOLLOWS },
      },
      agent: {
        tool: "volume_restore",
        options: { volume: { via: "volume" }, environment: AGENT_ENVIRONMENT, from: { via: "from" }, wait: { via: "wait_seconds" } },
      },
      ui: STAGED,
    },
  }),
  "volume.resize": operation({
    options: Schema.Struct({ volume: Name, environment: Name, size: Bytes, wait: Seconds }),
    surfaces: {
      cli: {
        route: VOLUME_RUNS,
        body: VOLUME_RUN_BODIES.resize,
        options: { volume: { via: ":id" }, environment: { via: "environment" }, size: { via: "maximum_bytes" }, wait: CLI_FOLLOWS },
      },
      agent: {
        tool: "volume_update",
        options: {
          volume: { via: "volume" },
          environment: AGENT_ENVIRONMENT,
          size: { via: "size" },
          wait: { omitted: "The agent reads the run with volume_show." },
        },
      },
      ui: {
        fn: "resizeVolumeServerFn",
        input: ResizeVolumeInput,
        ungated: "The human confirms in the page's own dialog; in a Protected Environment, someone who can't protect it requests the grow instead.",
        options: {
          volume: { via: "volumeId" },
          environment: { via: "environment" },
          size: { via: "maximumBytes" },
          wait: { omitted: "The drawer follows the run itself." },
        },
      },
    },
  }),
  "volume.seed": operation({
    options: Schema.Struct({ volume: Name, environment: Name, guid: Name, name: Name, at: Schema.Number }),
    surfaces: {
      cli: { absent: "The CLI's restore copies from a Server (volume.restore); restoring a snapshot is the dashboard's." },
      agent: { absent: "The agent rolls a Volume back to a snapshot through volume.rollback, which a person approves." },
      ui: {
        fn: "stageRestoreServerFn",
        input: StageRestoreInput,
        unkeyed: "Restoring a point into a new volume is off: it refuses before it changes anything.",
        options: { volume: { via: "volumeId" }, environment: { via: "environment" }, guid: { via: "guid" }, name: { via: "name" }, at: { via: "at" } },
      },
    },
  }),
  "volume.rollback": operation({
    options: Schema.Struct({ volume: Name, environment: Name, snapshot: Name }),
    surfaces: {
      cli: { absent: "`ployz volume rollback` reaches the Servers through Server Access, not a Cloud run." },
      agent: {
        tool: "volume_restore",
        selects: "snapshot",
        options: { volume: { via: "volume" }, environment: AGENT_ENVIRONMENT, snapshot: { via: "snapshot" } },
      },
      ui: { absent: "The dashboard's Roll back stages the restore (volume.seed) and the person signs it on the page." },
    },
  }),
  "volume.backup": operation({
    options: Schema.Struct({ volume: Name, environment: Name }),
    surfaces: {
      cli: { absent: "`ployz backup now` reaches the Servers through Server Access, not a Cloud run." },
      agent: { tool: "volume_backup", options: { volume: { via: "volume" }, environment: AGENT_ENVIRONMENT } },
      ui: { fn: "backUpNowServerFn", input: BackUpVolumeInput, ungated: "The human presses Back up now.", options: { volume: { via: "volumeId" }, environment: { via: "environment" } } },
    },
  }),
  "service.restart": serviceStopping(),
  "service.start": serviceStart,
  "service.stop": serviceStopping(),
  "service.move": operation({
    options: Schema.Struct({ service: Name, environment: Name, from: Name, to: Name }),
    surfaces: {
      cli: { absent: "`ployz service move` reaches the Servers through Server Access, not a Cloud run." },
      agent: { absent: "The agent's volume_move stages a Service's move with its Volume; no agent tool moves a Service that has none." },
      ui: {
        fn: "moveServiceServerFn",
        input: MoveServiceInput,
        ungated: "A move starts the new copy before it stops the old one, so it interrupts nothing, like a start.",
        options: { service: { via: "service" }, environment: { via: "environmentId" }, from: { via: "from" }, to: { via: "to" } },
      },
    },
  }),
  "deploy": operation({
    options: Schema.Struct({ recreate: Schema.Boolean, forgetOlder: Schema.Boolean, image: Names, at: Name }),
    surfaces: {
      cli: { absent: "`ployz deploy` admits its Deployment through the Config Store, not an /api/cli operation; --forget-older rides in the Service versions the device signs." },
      agent: {
        tool: "deploy",
        options: {
          recreate: { omitted: "Replacing unchanged containers, to readmit them or spread them onto a new Server, is a person's repair from the CLI." },
          forgetOlder: { omitted: "Refusing older versions is signed by the person's own key." },
          image: { omitted: "The agent sets the image with service_update, then deploys." },
          at: { via: "at" },
        },
      },
      ui: {
        absent: "The dashboard deploys through Store writes. An older commit deploys from the Service's Git settings (--at), and the image is set in the Service's settings before Deploy (--image). Replacing unchanged containers (--recreate) is a repair, and refusing older versions (--forget-older) is signed by the person's device key, both from the CLI.",
      },
    },
  }),
  "volume.add": operation({
    options: Schema.Struct({ sharedWrites: Schema.Boolean }),
    surfaces: {
      cli: { absent: "`ployz volume add --shared-writes` stages the Volume in the Store, not a Cloud run." },
      agent: { absent: "The agent's volume_add stages a Volume; volume_update sets shared writes before the deploy." },
      ui: { absent: "The dashboard's Volume drawer sets Allow shared writes before the deploy that creates it." },
    },
  }),
  "cluster.rename": operation({
    options: Schema.Struct({ name: ClusterName }),
    surfaces: {
      cli: { absent: "`ployz cluster name <name>` runs the cluster_rename command, which asks through its own gate." },
      agent: { absent: "Agents call the published cluster_rename command." },
      ui: {
        fn: "renameClusterServerFn",
        input: RenameClusterInput,
        ungated: "The human is the one renaming the Cluster.",
        options: { name: { via: "name" } },
      },
    },
  }),
  "ingress.use": operation({
    options: Schema.Struct({ to: Schema.Literals(DOORS_WANTS) }),
    surfaces: {
      cli: { absent: "`ployz cluster web-traffic` runs the web_traffic_use command, which asks through its own gate; `ployz ingress use` reaches the Servers through Server Access." },
      agent: { absent: "Agents call the published web_traffic_use command, and read where web traffic goes with cluster_show." },
      ui: {
        fn: "switchDoorsServerFn",
        input: SwitchDoorsInput,
        ungated: "The human read the review of every address that moves and pressed Switch.",
        options: { to: { via: "to" } },
      },
    },
  }),
  "private_access.use": operation({
    options: Schema.Struct({ to: Schema.Literals(PRIVATE_ACCESS_WANTS), authKey: Name }),
    surfaces: {
      cli: { absent: "`ployz private-access on|off` reaches the Servers through Server Access and seals the auth key to the Cluster. `ployz cluster private-access off` runs the private_access_use command, which asks through its own gate." },
      agent: { absent: "Agents call the published private_access_use command, which turns it off through its gate and refuses on: no agent may hold a secret's value." },
      ui: {
        fn: "setPrivateAccessServerFn",
        input: SetPrivateAccessInput,
        ungated: "The human pasted the auth key, which the browser sealed, pressed Connect and approved it with their passkey; or pressed Turn off.",
        options: { to: { via: "to" }, authKey: { via: "on" } },
      },
    },
  }),
  "cloudflare.setup": operation({
    options: Schema.Struct({ token: Name, zone: Name }),
    surfaces: {
      cli: { route: "POST cloudflare-setup", body: SetUpCloudflare, options: { token: { via: "token" }, zone: { via: "zone" } } },
      agent: { absent: "The API token is a secret, and no agent may hold a secret's value." },
      ui: {
        fn: "setUpCloudflareServerFn",
        input: SetUpCloudflareInput,
        ungated: "The human pasted the token, picked the zone and pressed Set up.",
        options: { token: { via: "token" }, zone: { via: "zone" } },
      },
    },
  }),
  "servers.forget_all": operation({
    options: Schema.Struct({ organization: Name }),
    surfaces: {
      cli: { route: "POST forget-servers", body: ForgetServers, options: { organization: { via: "organization" } } },
      agent: { absent: "Forgetting every Server stays with the human." },
      ui: {
        fn: "forgetServersServerFn",
        input: ForgetServersInput,
        options: { organization: { omitted: "The page's own dialog confirms; organizationSlug only addresses the call." } },
      },
    },
  }),
} as const;
