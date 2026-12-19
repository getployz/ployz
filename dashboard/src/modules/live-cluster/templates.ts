/**
 * The template catalog: Services that run together, shipped with the dashboard as static data. Installing one stages
 * each Service as a new one. A template's secrets are made and sealed in this browser to the Cluster's Sealing Key,
 * so Cloud only ever holds ciphertext. A template that keeps data declares Managed Volumes, each born on the Server
 * the person picks, which a signed Deploy makes before anything else, as `ployz volume add` does.
 */
import type { EnvValue, RequestedServiceSpec, SealedIdentity, ServiceVolume, VolumeBirth } from "@ployz/sdk";

const GIB = 1024 ** 3;

type TemplateVolume = { readonly name: string; readonly target: string; readonly gib: number };

type TemplateService = {
  readonly name: string;
  readonly image: string;
  readonly command?: ReadonlyArray<string>;
  /** Plain variables, shown in full in the approval. */
  readonly environment?: Readonly<Record<string, string>>;
  /** Variables that take a generated secret, named by the secret's key in {@link Template.secrets}. */
  readonly secrets?: Readonly<Record<string, string>>;
  readonly volume?: TemplateVolume;
};

export type Template = {
  readonly id: string;
  readonly name: string;
  readonly summary: string;
  /** Secrets this browser generates once per install, shared by every Service that names them. */
  readonly secrets: ReadonlyArray<string>;
  readonly services: ReadonlyArray<TemplateService>;
};

export const TEMPLATES: ReadonlyArray<Template> = [
  {
    id: "nginx",
    name: "Nginx",
    summary: "A web server for static files.",
    secrets: [],
    services: [{ name: "nginx", image: "nginx:1.29-alpine" }],
  },
  {
    id: "redis",
    name: "Redis",
    summary: "A key-value store that saves to disk.",
    secrets: [],
    services: [{
      name: "redis",
      image: "redis:8-alpine",
      command: ["redis-server", "--appendonly", "yes"],
      volume: { name: "redis-data", target: "/data", gib: 5 },
    }],
  },
  {
    id: "postgres",
    name: "Postgres and Adminer",
    summary: "A database with a generated password, and a web page to browse it.",
    secrets: ["password"],
    services: [
      {
        name: "postgres",
        image: "postgres:17-alpine",
        environment: { POSTGRES_USER: "app", POSTGRES_DB: "app", PGDATA: "/var/lib/postgresql/data/pgdata" },
        secrets: { POSTGRES_PASSWORD: "password" },
        volume: { name: "postgres-data", target: "/var/lib/postgresql/data", gib: 10 },
      },
      { name: "adminer", image: "adminer:5", environment: { ADMINER_DEFAULT_SERVER: "postgres" } },
    ],
  },
];

export const keepsData = (template: Template) => template.services.some((service) => service.volume !== undefined);

/** What installing makes in this browser: a Sealed value per secret, sealed for one Service, and a birth per Volume. */
export type Making = {
  readonly seal: (identity: SealedIdentity, key: string, plaintext: string) => EnvValue;
  readonly birth: (volume: string) => VolumeBirth;
  readonly identity: () => SealedIdentity;
};

/** A password a person never types: 24 random bytes, base64url. */
export const generatedSecret = () => btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(24))))
  .replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");

/**
 * `template`'s Services as new specs, each secret from `secrets` sealed through `making`, each Volume
 * born on the Server `making.birth` names.
 */
export function install(template: Template, secrets: Readonly<Record<string, string>>, making: Making): RequestedServiceSpec[] {
  return template.services.map((service): RequestedServiceSpec => {
    const environment: RequestedServiceSpec["container"]["environment"] = { ...service.environment };
    const sealedKeys = Object.entries(service.secrets ?? {});
    const identity = sealedKeys.length > 0 ? making.identity() : undefined;
    for (const [key, secret] of sealedKeys) {
      const plaintext = secrets[secret];
      if (plaintext === undefined || identity === undefined) throw new Error(`${template.name} names a secret, ${secret}, it doesn't make.`);
      environment[key] = making.seal(identity, key, plaintext);
    }
    const volumes: ServiceVolume[] = [];
    const mounts: RequestedServiceSpec["mounts"] = [];
    if (service.volume !== undefined) {
      const birth = making.birth(service.volume.name);
      volumes.push({
        reference: service.volume.name,
        source: { kind: "provisioned", name: service.volume.name, maximum_bytes: service.volume.gib * GIB, labels: {}, birth },
      });
      mounts.push({ volume: service.volume.name, target: service.volume.target, read_only: false, no_copy: false, subpath: null });
    }
    // SAFETY: the Servers fill every field left out with its default, as a Service `ployz service add` stages.
    const container = { image: service.image, pull_policy: "missing", environment } as RequestedServiceSpec["container"];
    if (service.command !== undefined) container.command = [...service.command];
    if (identity !== undefined) container.sealed_identity = identity;
    // SAFETY: as above, the Servers fill the rest.
    return { name: service.name, mode: { mode: "replicated", replicas: 1 }, container, volumes, mounts } as RequestedServiceSpec;
  });
}
