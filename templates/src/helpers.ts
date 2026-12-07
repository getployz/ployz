export type TemplateInputKind = "string" | "number" | "boolean" | "select" | "secret";

export interface TemplateInput {
  key: string;
  label: string;
  hint?: string;
  kind: TemplateInputKind;
  required: boolean;
  default?: string | number | boolean;
  min?: number;
  max?: number;
  options?: string[];
}

export type TemplateSource = { kind: "image"; image: string };

export interface ServiceTemplateStamp {
  id: string;
  version: number;
}

export type TemplateHealthcheck =
  | { path: string; timeoutSeconds?: number }
  | { command: string; timeoutSeconds?: number };

export interface TemplatePublic {
  port?: number;
}

export interface TemplateEnvEntry {
  value: string;
  exported?: boolean;
  secret?: boolean;
}

export interface TemplateService {
  key: string;
  source: TemplateSource;
  template?: ServiceTemplateStamp;
  startCommand?: string;
  preDeployCommand?: string;
  healthcheck?: TemplateHealthcheck;
  replicas?: number;
  stopGracePeriod?: number;
  stopSignal?: string;
  restartPolicy?: "unless-stopped" | "always" | "on-failure" | "no";
  public?: TemplatePublic;
  env: Record<string, TemplateEnvEntry>;
}

export interface TemplateMount {
  service: string;
  path: string;
}

export interface TemplateVolume {
  key: string;
  sizeGb?: number;
  sharedWrites?: boolean;
  mounts: TemplateMount[];
}

export interface TemplateConfigFile {
  name: string;
  content: string;
  mode?: string;
  uid?: number;
  gid?: number;
}

export interface TemplateConfig {
  key: string;
  files: TemplateConfigFile[];
  mounts: TemplateMount[];
}

export interface TemplateGroup {
  name: string;
  members: string[];
  children: TemplateGroup[];
}

export interface TemplateSpec {
  schema: 1;
  id?: string;
  version?: number;
  appVersion?: string;
  name: string;
  description: string;
  category: string;
  icon: string;
  inputs?: TemplateInput[];
  services: TemplateService[];
  volumes?: TemplateVolume[];
  configs?: TemplateConfig[];
  groups?: TemplateGroup[];
}

export type EnvInput = string | TemplateEnvEntry;

export interface ServiceOptions {
  image: string;
  template?: ServiceTemplateStamp;
  startCommand?: string;
  preDeployCommand?: string;
  healthcheck?: TemplateHealthcheck;
  replicas?: number;
  stopGracePeriod?: number;
  stopSignal?: string;
  restartPolicy?: "unless-stopped" | "always" | "on-failure" | "no";
  public?: TemplatePublic;
  env?: Record<string, EnvInput>;
}

export function secret(length: number, charset = "a-zA-Z0-9"): string {
  return `\${{ secret(${length}, "${charset}") }}`;
}

export function hex(bytes: number): string {
  return secret(bytes * 2, "0-9a-f");
}

export function base64(bytes: number): string {
  if (bytes <= 0 || bytes % 3 !== 0) {
    throw new Error(`base64(bytes) requires a positive multiple of 3 for unpadded output; got ${bytes}`);
  }
  return secret((bytes / 3) * 4, "A-Za-z0-9+/");
}

export function ref(serviceKey: string, key: string): string {
  return `\${{ ${serviceKey}.${key} }}`;
}

export function inputRef(key: string): string {
  return `\${{ inputs.${key} }}`;
}

export const input = {
  string(key: string, opts: { label: string; hint?: string; required?: boolean; default?: string }): TemplateInput {
    return { key, label: opts.label, kind: "string", required: opts.required ?? false, ...(opts.hint !== undefined ? { hint: opts.hint } : {}), ...(opts.default !== undefined ? { default: opts.default } : {}) };
  },
  number(key: string, opts: { label: string; hint?: string; required?: boolean; default?: number; min?: number; max?: number }): TemplateInput {
    return { key, label: opts.label, kind: "number", required: opts.required ?? false, ...(opts.hint !== undefined ? { hint: opts.hint } : {}), ...(opts.default !== undefined ? { default: opts.default } : {}), ...(opts.min !== undefined ? { min: opts.min } : {}), ...(opts.max !== undefined ? { max: opts.max } : {}) };
  },
  boolean(key: string, opts: { label: string; hint?: string; required?: boolean; default?: boolean }): TemplateInput {
    return { key, label: opts.label, kind: "boolean", required: opts.required ?? false, ...(opts.hint !== undefined ? { hint: opts.hint } : {}), ...(opts.default !== undefined ? { default: opts.default } : {}) };
  },
  select(key: string, opts: { label: string; hint?: string; required?: boolean; default?: string; options: string[] }): TemplateInput {
    return { key, label: opts.label, kind: "select", required: opts.required ?? false, options: opts.options, ...(opts.hint !== undefined ? { hint: opts.hint } : {}), ...(opts.default !== undefined ? { default: opts.default } : {}) };
  },
  secret(key: string, opts: { label: string; hint?: string; required?: boolean }): TemplateInput {
    return { key, label: opts.label, kind: "secret", required: opts.required ?? true, ...(opts.hint !== undefined ? { hint: opts.hint } : {}) };
  },
};

export function service(key: string, opts: ServiceOptions): TemplateService {
  const env: Record<string, TemplateEnvEntry> = {};
  for (const [envKey, entry] of Object.entries(opts.env ?? {})) {
    env[envKey] = typeof entry === "string" ? { value: entry } : entry;
  }
  return {
    key,
    source: { kind: "image", image: opts.image },
    ...(opts.template !== undefined ? { template: opts.template } : {}),
    ...(opts.startCommand !== undefined ? { startCommand: opts.startCommand } : {}),
    ...(opts.preDeployCommand !== undefined ? { preDeployCommand: opts.preDeployCommand } : {}),
    ...(opts.healthcheck !== undefined ? { healthcheck: opts.healthcheck } : {}),
    ...(opts.replicas !== undefined ? { replicas: opts.replicas } : {}),
    ...(opts.stopGracePeriod !== undefined ? { stopGracePeriod: opts.stopGracePeriod } : {}),
    ...(opts.stopSignal !== undefined ? { stopSignal: opts.stopSignal } : {}),
    ...(opts.restartPolicy !== undefined ? { restartPolicy: opts.restartPolicy } : {}),
    ...(opts.public !== undefined ? { public: opts.public } : {}),
    env,
  };
}

export function volume(key: string, mounts: TemplateMount[], opts?: { sizeGb?: number; sharedWrites?: boolean }): TemplateVolume {
  return {
    key,
    mounts,
    ...(opts?.sizeGb !== undefined ? { sizeGb: opts.sizeGb } : {}),
    ...(opts?.sharedWrites !== undefined ? { sharedWrites: opts.sharedWrites } : {}),
  };
}

export function config(key: string, files: TemplateConfigFile[], mounts: TemplateMount[]): TemplateConfig {
  return { key, files, mounts };
}

export function group(name: string, members: string[], children: TemplateGroup[] = []): TemplateGroup {
  return { name, members, children };
}

export function template(spec: Omit<TemplateSpec, "schema">): TemplateSpec {
  return { schema: 1, ...spec };
}

export interface DatabaseBundle {
  service: TemplateService;
  volume: TemplateVolume;
  env: Record<string, string>;
}

const DATABASE_PASSWORD = secret(32, "a-zA-Z");
const PRIVATE_HOST = "${{ PLOYZ_PRIVATE_DOMAIN }}";

function exportedEnv(entries: Record<string, string>): Record<string, TemplateEnvEntry> {
  const out: Record<string, TemplateEnvEntry> = {};
  for (const [k, v] of Object.entries(entries)) {
    out[k] = { value: v, exported: true };
  }
  return out;
}

export function postgres(key = "postgres", opts?: { database?: string; user?: string; volumeKey?: string }): DatabaseBundle {
  const db = opts?.database ?? "ployz";
  const user = opts?.user ?? "postgres";
  const volKey = opts?.volumeKey ?? `${key}-data`;
  return {
    service: service(key, {
      image: "ghcr.io/railwayapp-templates/postgres-ssl:18",
      template: { id: "postgres", version: 1 },
      healthcheck: { command: "pg_isready -h 127.0.0.1 -p 5432" },
      env: exportedEnv({
        POSTGRES_USER: user,
        POSTGRES_PASSWORD: DATABASE_PASSWORD,
        POSTGRES_DB: db,
        PGDATA: "/var/lib/postgresql/data/pgdata",
        SSL_CERT_DAYS: "820",
        PGUSER: "${{ POSTGRES_USER }}",
        PGPASSWORD: "${{ POSTGRES_PASSWORD }}",
        PGDATABASE: "${{ POSTGRES_DB }}",
        PGHOST: PRIVATE_HOST,
        PGPORT: "5432",
        DATABASE_URL: `postgresql://\${{ PGUSER }}:\${{ POSTGRES_PASSWORD }}@${PRIVATE_HOST}:5432/\${{ PGDATABASE }}`,
      }),
    }),
    volume: volume(volKey, [{ service: key, path: "/var/lib/postgresql/data" }]),
    env: {
      DATABASE_URL: ref(key, "DATABASE_URL"),
      PGHOST: ref(key, "PGHOST"),
      PGPORT: ref(key, "PGPORT"),
      PGUSER: ref(key, "PGUSER"),
      PGPASSWORD: ref(key, "POSTGRES_PASSWORD"),
      PGDATABASE: ref(key, "PGDATABASE"),
    },
  };
}

export function redis(key = "redis", opts?: { volumeKey?: string }): DatabaseBundle {
  const volKey = opts?.volumeKey ?? `${key}-data`;
  return {
    service: service(key, {
      image: "redis:8.2",
      template: { id: "redis", version: 1 },
      startCommand: `sh -c 'exec docker-entrypoint.sh redis-server --requirepass "$REDIS_PASSWORD" --save 60 1 --dir /data'`,
      healthcheck: { command: `redis-cli -h 127.0.0.1 -a "$REDIS_PASSWORD" --no-auth-warning ping | grep -q PONG` },
      env: exportedEnv({
        REDIS_PASSWORD: DATABASE_PASSWORD,
        REDISUSER: "default",
        REDISPASSWORD: "${{ REDIS_PASSWORD }}",
        REDISHOST: PRIVATE_HOST,
        REDISPORT: "6379",
        REDIS_URL: "redis://${{ REDISUSER }}:${{ REDIS_PASSWORD }}@${{ REDISHOST }}:${{ REDISPORT }}",
      }),
    }),
    volume: volume(volKey, [{ service: key, path: "/data" }]),
    env: {
      REDIS_URL: ref(key, "REDIS_URL"),
      REDISHOST: ref(key, "REDISHOST"),
      REDISPORT: ref(key, "REDISPORT"),
      REDISUSER: ref(key, "REDISUSER"),
      REDISPASSWORD: ref(key, "REDIS_PASSWORD"),
    },
  };
}

export function mongodb(key = "mongodb", opts?: { user?: string; volumeKey?: string }): DatabaseBundle {
  const user = opts?.user ?? "mongo";
  const volKey = opts?.volumeKey ?? `${key}-data`;
  return {
    service: service(key, {
      image: "mongo:8.0",
      template: { id: "mongodb", version: 1 },
      startCommand: "docker-entrypoint.sh mongod --ipv6 --bind_ip ::,0.0.0.0 --setParameter diagnosticDataCollectionEnabled=false",
      healthcheck: { command: `mongosh --quiet --host 127.0.0.1 --eval "db.adminCommand('ping').ok" | grep -q 1` },
      env: exportedEnv({
        MONGO_INITDB_ROOT_USERNAME: user,
        MONGO_INITDB_ROOT_PASSWORD: DATABASE_PASSWORD,
        MONGOUSER: "${{ MONGO_INITDB_ROOT_USERNAME }}",
        MONGOPASSWORD: "${{ MONGO_INITDB_ROOT_PASSWORD }}",
        MONGOHOST: PRIVATE_HOST,
        MONGOPORT: "27017",
        MONGO_URL: `mongodb://\${{ MONGO_INITDB_ROOT_USERNAME }}:\${{ MONGO_INITDB_ROOT_PASSWORD }}@${PRIVATE_HOST}:27017`,
      }),
    }),
    volume: volume(volKey, [{ service: key, path: "/data/db" }]),
    env: {
      MONGO_URL: ref(key, "MONGO_URL"),
      MONGOHOST: ref(key, "MONGOHOST"),
      MONGOPORT: ref(key, "MONGOPORT"),
      MONGOUSER: ref(key, "MONGOUSER"),
      MONGOPASSWORD: ref(key, "MONGO_INITDB_ROOT_PASSWORD"),
    },
  };
}

export function mysql(key = "mysql", opts?: { database?: string; volumeKey?: string }): DatabaseBundle {
  const db = opts?.database ?? "ployz";
  const volKey = opts?.volumeKey ?? `${key}-data`;
  return {
    service: service(key, {
      image: "mysql:9.4",
      template: { id: "mysql", version: 1 },
      startCommand: "docker-entrypoint.sh mysqld --innodb-use-native-aio=0 --disable-log-bin --performance_schema=0",
      healthcheck: { command: `mysqladmin ping -h 127.0.0.1 -uroot -p"$MYSQL_ROOT_PASSWORD" --silent` },
      env: exportedEnv({
        MYSQL_ROOT_PASSWORD: DATABASE_PASSWORD,
        MYSQL_DATABASE: db,
        MYSQLUSER: "root",
        MYSQLPASSWORD: "${{ MYSQL_ROOT_PASSWORD }}",
        MYSQLDATABASE: "${{ MYSQL_DATABASE }}",
        MYSQLHOST: PRIVATE_HOST,
        MYSQLPORT: "3306",
        MYSQL_URL: `mysql://\${{ MYSQLUSER }}:\${{ MYSQL_ROOT_PASSWORD }}@${PRIVATE_HOST}:3306/\${{ MYSQL_DATABASE }}`,
      }),
    }),
    volume: volume(volKey, [{ service: key, path: "/var/lib/mysql" }]),
    env: {
      MYSQL_URL: ref(key, "MYSQL_URL"),
      MYSQLHOST: ref(key, "MYSQLHOST"),
      MYSQLPORT: ref(key, "MYSQLPORT"),
      MYSQLUSER: ref(key, "MYSQLUSER"),
      MYSQLPASSWORD: ref(key, "MYSQL_ROOT_PASSWORD"),
      MYSQLDATABASE: ref(key, "MYSQL_DATABASE"),
    },
  };
}
