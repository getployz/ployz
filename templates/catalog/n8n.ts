import { group, hex, input, inputRef, postgres, service, template, volume } from "../src/helpers.ts";

const db = postgres("postgres", { database: "n8n" });

const app = service("n8n", {
  image: "docker.io/n8nio/n8n:1.123.32",
  template: { id: "n8n", version: 1 },
  healthcheck: { path: "/healthz", timeoutSeconds: 60 },
  public: { port: 5678 },
  env: {
    PORT: "5678",
    N8N_HOST: "${{ PLOYZ_PUBLIC_DOMAIN }}",
    N8N_PORT: "5678",
    N8N_PROTOCOL: "https",
    WEBHOOK_URL: "https://${{ PLOYZ_PUBLIC_DOMAIN }}/",
    N8N_ENCRYPTION_KEY: hex(32),
    DB_TYPE: "postgresdb",
    DB_POSTGRESDB_HOST: db.env.PGHOST!,
    DB_POSTGRESDB_PORT: db.env.PGPORT!,
    DB_POSTGRESDB_DATABASE: db.env.PGDATABASE!,
    DB_POSTGRESDB_USER: db.env.PGUSER!,
    DB_POSTGRESDB_PASSWORD: db.env.PGPASSWORD!,
    GENERIC_TIMEZONE: inputRef("TIMEZONE"),
  },
});

export default template({
  id: "n8n",
  version: 1,
  appVersion: "1.123",
  name: "n8n",
  description: "Automate workflows across your apps, APIs and AI models, backed by PostgreSQL.",
  category: "automation",
  icon: "n8n",
  inputs: [
    input.string("TIMEZONE", {
      label: "Timezone",
      hint: "Optional IANA timezone for scheduled workflows (e.g. America/New_York).",
      required: false,
    }),
  ],
  services: [app, db.service],
  volumes: [
    volume("n8n-data", [{ service: "n8n", path: "/home/node/.n8n" }]),
    db.volume,
  ],
  groups: [group("n8n", ["n8n", "postgres"])],
});
