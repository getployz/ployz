import { group, hex, input, inputRef, postgres, redis, service, template, volume } from "../src/helpers.ts";

const db = postgres("postgres", { database: "n8n" });
const queue = redis("redis");

const app = service("n8n", {
  image: "docker.n8n.io/n8nio/n8n:1.95.3",
  template: { id: "n8n", version: 1 },
  healthcheck: { path: "/healthz", timeoutSeconds: 60 },
  public: { port: 5678 },
  env: {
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
    EXECUTIONS_MODE: "queue",
    QUEUE_BULL_REDIS_HOST: queue.env.REDISHOST!,
    QUEUE_BULL_REDIS_PORT: queue.env.REDISPORT!,
    QUEUE_BULL_REDIS_PASSWORD: queue.env.REDISPASSWORD!,
    GENERIC_TIMEZONE: inputRef("TIMEZONE"),
  },
});

export default template({
  id: "n8n",
  version: 1,
  appVersion: "1.95",
  name: "n8n",
  description: "Workflow automation with PostgreSQL storage and Redis queue backing.",
  category: "automation",
  icon: "n8n",
  inputs: [
    input.string("TIMEZONE", {
      label: "Timezone",
      hint: "Optional IANA timezone for scheduled workflows (e.g. America/New_York).",
      required: false,
    }),
  ],
  services: [app, db.service, queue.service],
  volumes: [
    volume("n8n-data", [{ service: "n8n", path: "/home/node/.n8n" }]),
    db.volume,
    queue.volume,
  ],
  groups: [group("n8n", ["n8n", "postgres", "redis"])],
});
