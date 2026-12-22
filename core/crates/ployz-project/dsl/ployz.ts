import type {
  BuildMethod,
  Replicas,
  ServiceCommand,
  ServiceRestartPolicy,
  ServiceRouteLogin,
  ServiceStopSignal,
  ServiceTemplate,
  TemplateConfig,
  TemplateEnvEntry,
  TemplateFeature,
  TemplateGroup,
  TemplateHealthcheck,
  TemplateInput,
  TemplateService,
  TemplateSpec,
  TemplateVolume,
} from "./template-spec.d.ts";

export type * from "./template-spec.d.ts";

/** The Environment the file is applied to. */
export interface Env {
  readonly name: string;
}

interface Given {
  readonly env: Env;
  readonly catalog: Readonly<Record<string, TemplateSpec>>;
}

declare const __ployz: Given;

export const env: Env = __ployz.env;

/** Set elsewhere: the dashboard or `ployz set --secret`. The file never holds its value. */
export interface Elsewhere {
  readonly elsewhere: true;
}

export type EnvValue = string | Elsewhere | { value: string | Elsewhere; exported?: boolean };

export const secret = {
  /** Random characters, made once where the file is first applied, then kept. */
  generate(length = 32, charset = "a-zA-Z0-9"): string {
    return `\${{ secret(${length}, "${charset}") }}`;
  },
  elsewhere(): Elsewhere {
    return { elsewhere: true };
  },
};

export interface Service {
  readonly name: string;
  readonly spec: TemplateService;
}

/** A variable of another Service, by its name. */
export function ref(service: Service | string, key: string): string {
  const name = typeof service === "string" ? service : service.name;
  return `\${{ ${name}.${key} }}`;
}

export interface Domain {
  readonly generated?: { port?: number; login?: true | ServiceRouteLogin };
  readonly hostname?: string;
  readonly port?: number;
  readonly login?: boolean | ServiceRouteLogin;
}

export interface DomainOptions {
  port?: number;
  /** Its Ployz login, `false` for none; omitted, the generated domain's, else the one it has, else its Service's. */
  login?: boolean | ServiceRouteLogin;
  /** The Environments it is added in; every one when omitted. */
  only?: string | readonly string[];
}

function onlyHere(only: DomainOptions["only"]): boolean {
  if (only === undefined) return true;
  return (typeof only === "string" ? [only] : only).includes(env.name);
}

export function domain(hostname: string, options: DomainOptions = {}): Domain | undefined {
  if (!onlyHere(options.only)) return undefined;
  return { hostname, port: options.port, login: options.login };
}

domain.generated = (options: { port?: number; login?: true | ServiceRouteLogin; only?: DomainOptions["only"] } = {}): Domain | undefined => {
  if (!onlyHere(options.only)) return undefined;
  return { generated: { port: options.port, login: options.login } };
};

export interface ServiceOptions {
  image?: string;
  repo?: string;
  branch?: string;
  root?: string;
  build?: { method?: BuildMethod; dockerfile?: string; command?: string };
  start?: ServiceCommand;
  replaceEntrypoint?: boolean;
  preDeploy?: ServiceCommand;
  preDeployTimeout?: number;
  healthcheck?: TemplateHealthcheck;
  replicas?: Replicas;
  stopGracePeriod?: number;
  stopSignal?: ServiceStopSignal;
  restartPolicy?: ServiceRestartPolicy;
  domains?: readonly (Domain | undefined)[];
  /** Most vCPUs each replica may use. */
  cpu?: number;
  /** Most memory each replica may use, in GB. */
  memory?: number;
  after?: readonly (Service | string)[];
  template?: ServiceTemplate;
  env?: Record<string, EnvValue>;
}

const elsewhere = new Map<string, { service: string; key: string }>();

function entry(service: string, key: string, value: EnvValue): TemplateEnvEntry {
  if (typeof value === "string") return { value };
  if ("elsewhere" in value) {
    const input = `${service.replace(/-/g, "_")}__${key}`;
    elsewhere.set(input, { service, key });
    return { value: `\${{ inputs.${input} }}` };
  }
  return { ...entry(service, key, value.value), exported: value.exported };
}

export function service(name: string, options: ServiceOptions): Service {
  if ((options.image === undefined) === (options.repo === undefined)) {
    throw new Error(`service ${name}: give it an image or a repo, not both`);
  }
  const domains = (options.domains ?? []).filter((d): d is Domain => d !== undefined);
  const generated = domains.find((d) => d.generated !== undefined)?.generated;
  const spec: TemplateService = {
    key: name,
    source: options.image !== undefined
      ? { kind: "image", image: options.image }
      : { kind: "repository", repository: options.repo!, branch: options.branch, rootDir: options.root },
    build: options.build && {
      method: options.build.method,
      dockerfilePath: options.build.dockerfile,
      command: options.build.command,
    },
    template: options.template,
    startCommand: options.start,
    replaceEntrypoint: options.replaceEntrypoint,
    preDeployCommand: options.preDeploy,
    preDeployTimeout: options.preDeployTimeout,
    healthcheck: options.healthcheck,
    replicas: options.replicas,
    stopGracePeriod: options.stopGracePeriod,
    stopSignal: options.stopSignal,
    restartPolicy: options.restartPolicy,
    public: generated && { port: generated.port, login: generated.login },
    domains: domains.flatMap((d) => d.hostname === undefined ? [] : [{ hostname: d.hostname, port: d.port, login: d.login }]),
    cpuLimit: options.cpu,
    memLimit: options.memory,
    after: options.after?.map((s) => typeof s === "string" ? s : s.name),
    env: Object.fromEntries(Object.entries(options.env ?? {}).map(([key, value]) => [key, entry(name, key, value)])),
  };
  return { name, spec };
}

export interface Mount {
  service: Service | string;
  path: string;
}

function mounted(mounts: readonly Mount[] | undefined) {
  return (mounts ?? []).map((m) => ({ service: typeof m.service === "string" ? m.service : m.service.name, path: m.path }));
}

export function volume(
  name: string,
  options: { sizeGb?: number; sharedWrites?: boolean; mounts?: readonly Mount[] } = {},
): TemplateVolume {
  return { key: name, sizeGb: options.sizeGb, sharedWrites: options.sharedWrites, mounts: mounted(options.mounts) };
}

export function config(name: string, options: { files: Record<string, string>; mounts?: readonly Mount[] }): TemplateConfig {
  return {
    key: name,
    files: Object.entries(options.files).map(([file, content]) => ({ name: file, content })),
    mounts: mounted(options.mounts),
  };
}

export interface Used {
  readonly services: readonly Service[];
  readonly volumes: readonly TemplateVolume[];
  readonly configs: readonly TemplateConfig[];
  readonly service: (key: string) => Service;
}

/** A catalog template, such as `postgres@2`: its Services, Volumes and Configs join the project as they are. */
export function use(id: string): Used {
  const spec = __ployz.catalog[id];
  if (spec === undefined) throw new Error(`use("${id}"): no such template`);
  const services = spec.services.map((s) => ({ name: s.key, spec: s }));
  return {
    services,
    volumes: spec.volumes ?? [],
    configs: spec.configs ?? [],
    service(key) {
      const found = services.find((s) => s.name === key);
      if (found === undefined) throw new Error(`use("${id}") has no service ${key}`);
      return found;
    },
  };
}

export interface ProjectOptions {
  services: readonly Service[];
  volumes?: readonly TemplateVolume[];
  configs?: readonly TemplateConfig[];
  groups?: readonly { name: string; members: readonly (Service | string)[] }[];
}

function features(services: readonly TemplateService[]): TemplateFeature[] {
  const found = new Set<TemplateFeature>();
  for (const s of services) {
    if (s.source.kind === "repository") found.add("repository");
    if ((s.domains ?? []).length > 0) found.add("domains");
    if (s.cpuLimit !== undefined || s.memLimit !== undefined) found.add("limits");
    if (s.public?.login !== undefined || (s.domains ?? []).some((d) => d.login !== undefined && d.login !== false)) found.add("login");
    if ((s.domains ?? []).some((d) => (d.login === undefined ? s.public?.login !== undefined : d.login !== false))) found.add("domain_login");
    if (Object.values(s.env ?? {}).some((e) => /^\$\{\{\s*uuid\s*\(\s*\)\s*\}\}$/.test(e.value.trim()))) found.add("uuid");
    if (s.healthcheck !== undefined && "path" in s.healthcheck && s.healthcheck.port !== undefined) found.add("healthcheck_port");
    if ((s.healthcheck?.timeoutSeconds ?? 0) > 300) found.add("long_healthcheck");
  }
  return [...found].sort();
}

export function project(name: string, options: ProjectOptions): TemplateSpec {
  const services = options.services.map((s) => s.spec);
  const inputs: TemplateInput[] = [...elsewhere].map(([key, at]) => ({
    key,
    label: `${at.service} ${at.key}`,
    kind: "secret",
    required: false,
  }));
  const groups: TemplateGroup[] = (options.groups ?? []).map((g) => ({
    name: g.name,
    members: g.members.map((m) => typeof m === "string" ? m : m.name),
  }));
  return {
    requires: features(services),
    name,
    description: "",
    category: "project",
    icon: "",
    inputs,
    services,
    volumes: [...(options.volumes ?? [])],
    configs: [...(options.configs ?? [])],
    groups,
  };
}
