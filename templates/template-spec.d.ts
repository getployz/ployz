// Generated from ployz-store's template types. Rerun the test that checks it with PLOYZ_BLESS=1.

export type BranchName = string;

export type BuildMethod = "dockerfile" | "railpack";

export type ConfigFileName = string;

export type FileMode = string;

export type Hostname = string;

export type InputFormat = "email";

export type JsonValue = number | string | boolean | Array<JsonValue> | { [key in string]: JsonValue } | null;

export type Pool = string;

export type Region = string;

export type RegionReplicas = { [region in string]: number };

export type ReplicaRow = {
/**
 * The Servers' `region` label. None is the Environment's region.
 */
region?: Region,
/**
 * The Servers' `pool` label. None runs only on Servers in no pool.
 */
pool?: Pool,
/**
 * Labels each Server carries with these values, compared without case.
 */
labels?: { [key in string]: string },
/**
 * Labels no Server of the row carries.
 */
without?: Array<string>, count: number, };

export type ReplicaRows = Array<ReplicaRow>;

export type Replicas = number | RegionReplicas | ReplicaRows;

export type RepositoryName = string;

export type ServiceCommand = string | Array<string>;

export type ServiceRestartPolicy = 'unless-stopped' | 'always' | 'on-failure' | 'no';

export type ServiceRouteLogin = {
/**
 * Paths anyone reaches without signing in.
 */
open?: Array<string>,
/**
 * The only paths that need the login.
 */
only?: Array<string>,
/**
 * The header the app reads the signed-in person's email from.
 */
userHeader?: string, };

export type ServiceStopSignal = "SIGTERM" | "SIGINT" | "SIGQUIT" | "SIGHUP" | "SIGUSR1" | "SIGUSR2" | "SIGWINCH";

export type ServiceTemplate = { id: ServiceTemplateId,
/**
 * Starts at 1; zero is rejected.
 */
version: number,
/**
 * Which of the template's variants was installed; none for a template without variants.
 */
variant?: TemplateVariantId, };

export type ServiceTemplateId = string;

export type TemplateBuild = { method?: BuildMethod, dockerfilePath?: string, command?: string, };

export type TemplateCommandHealthcheck = { command: ServiceCommand, timeoutSeconds?: number, };

export type TemplateConfig = { key: string, files: Array<TemplateConfigFile>, mounts: Array<TemplateMount>, };

export type TemplateConfigFile = { name: ConfigFileName, content: string, mode?: FileMode, uid?: number, gid?: number, };

export type TemplateDomain = { hostname: Hostname, port?: number,
/**
 * Its Ployz login: `true` or its options, `false` for none. Omitted, the Service's
 * `public.login`.
 */
login?: TemplateDomainLogin, };

export type TemplateDomainLogin = false | TemplateLogin;

export type TemplateEnvEntry = {
/**
 * Text with `${{ service.KEY }}` references, `${{ inputs.KEY }}`, or a generated
 * secret as the whole value: `${{ secret(32, "a-zA-Z0-9") }}` for random
 * characters, `${{ uuid() }}` for a random version 4 UUID, or
 * `${{ keypair("ed25519", "PUBLIC_KEY") }}` for an Ed25519 private key whose
 * public key goes in the plain variable `PUBLIC_KEY` of this Service, which other
 * Services can reference. A keypair's optional third argument is the encoding of
 * both halves: `"base64url"` (the default, unpadded), `"base64"` or `"hex"`. Each
 * is made, and sealed, where the template is installed, never in Ployz Cloud.
 */
value: string, exported?: boolean, secret?: boolean, };

export type TemplateFeature = "repository" | "domains" | "limits" | "login" | "domain_login" | "uuid" | "healthcheck_port" | "long_healthcheck";

export type TemplateGroup = { name: string, members: Array<string>, children?: Array<TemplateGroup>, };

export type TemplateHealthcheck = TemplateHttpHealthcheck | TemplateCommandHealthcheck;

export type TemplateHttpHealthcheck = { path: string,
/**
 * None probes `public.port`, else the port the domains share, else PORT.
 */
port?: number, timeoutSeconds?: number, };

export type TemplateIndex = { templates: Array<TemplateIndexEntry>, };

export type TemplateIndexEntry = { id: string, version: number,
/**
 * The spec's `requires`, so a picker hides what it can't install without fetching it.
 */
requires?: Array<TemplateFeature>, name: string, description: string, kind?: TemplateKind, category: string, appVersion?: string,
/**
 * The icon's path, relative to `index.json`.
 */
icon: string,
/**
 * The builds a person picks from, the default first. Empty for a template with one spec.
 */
variants?: Array<TemplateVariant>, };

export type TemplateInput = { key: string, label: string, hint?: string, kind: TemplateInputKind, required: boolean, default?: JsonValue, min?: number, max?: number, options?: Array<string>, minLength?: number, maxLength?: number,
/**
 * A regular expression the whole value must match, in the syntax Rust's `regex` and
 * JavaScript share.
 */
pattern?: string, format?: InputFormat, };

export type TemplateInputKind = "string" | "number" | "boolean" | "select" | "secret";

export type TemplateKind = "template" | "database";

export type TemplateLogin = true | ServiceRouteLogin;

export type TemplateMount = { service: string, path: string, };

export type TemplatePublic = { port?: number, login?: TemplateLogin, };

export type TemplateService = { key: string, source: TemplateSource, build?: TemplateBuild, template?: ServiceTemplate, startCommand?: ServiceCommand, replaceEntrypoint?: boolean, preDeployCommand?: ServiceCommand, preDeployTimeout?: number, healthcheck?: TemplateHealthcheck, replicas?: Replicas, stopGracePeriod?: number, stopSignal?: ServiceStopSignal, restartPolicy?: ServiceRestartPolicy, public?: TemplatePublic, domains?: Array<TemplateDomain>,
/**
 * Most vCPUs each replica may use.
 */
cpuLimit?: number,
/**
 * Most memory each replica may use, in GB.
 */
memLimit?: number,
/**
 * Keys of the template's services this one starts after.
 */
after?: Array<string>, env: { [key in string]: TemplateEnvEntry }, };

export type TemplateSource = { "kind": "image", image: string, } | { "kind": "repository", repository: RepositoryName,
/**
 * None is the repository's default branch.
 */
branch?: BranchName, rootDir?: string, };

export type TemplateSpec = {
/**
 * The features a reader must implement to install this template.
 */
requires?: Array<TemplateFeature>, id?: string, version?: number,
/**
 * Which of the template's variants this spec is; none for a template without variants.
 * Its own Services' stamps name the same variant.
 */
variant?: string, appVersion?: string, name: string, description: string, kind?: TemplateKind, category: string, icon: string, inputs?: Array<TemplateInput>, services: Array<TemplateService>, volumes?: Array<TemplateVolume>, configs?: Array<TemplateConfig>, groups?: Array<TemplateGroup>, };

export type TemplateVariant = { id: string, name: string,
/**
 * One line on when to pick it.
 */
description: string,
/**
 * The variant spec's `requires`; the entry's own `requires` are the default's.
 */
requires?: Array<TemplateFeature>, };

export type TemplateVariantId = string;

export type TemplateVolume = { key: string, sizeGb?: number, sharedWrites?: boolean, mounts: Array<TemplateMount>, };

