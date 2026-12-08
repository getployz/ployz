import { group, input, inputRef, postgres, secret, service, template, volume } from "../src/helpers.ts";

const db = postgres("postgres", { database: "grafana" });

const app = service("grafana", {
  image: "grafana/grafana-oss:11.6.0",
  template: { id: "grafana", version: 1 },
  healthcheck: { path: "/api/health", timeoutSeconds: 60 },
  public: { port: 3000 },
  env: {
    PORT: "3000",
    GF_SERVER_ROOT_URL: "https://${{ PLOYZ_PUBLIC_DOMAIN }}",
    GF_SECURITY_ADMIN_USER: inputRef("ADMIN_USER"),
    GF_SECURITY_ADMIN_PASSWORD: secret(32, "a-zA-Z0-9"),
    GF_DATABASE_TYPE: "postgres",
    GF_DATABASE_HOST: `${db.env.PGHOST!}:${db.env.PGPORT!}`,
    GF_DATABASE_NAME: db.env.PGDATABASE!,
    GF_DATABASE_USER: db.env.PGUSER!,
    GF_DATABASE_PASSWORD: db.env.PGPASSWORD!,
  },
});

export default template({
  id: "grafana",
  version: 1,
  appVersion: "11.6",
  name: "Grafana",
  description: "Dashboards and alerts for your metrics, logs and traces, backed by PostgreSQL.",
  category: "observability",
  icon: "grafana",
  inputs: [
    input.string("ADMIN_USER", {
      label: "Admin username",
      required: false,
      default: "admin",
    }),
  ],
  services: [app, db.service],
  volumes: [
    volume("grafana-data", [{ service: "grafana", path: "/var/lib/grafana" }]),
    db.volume,
  ],
  groups: [group("Grafana", ["grafana", "postgres"])],
});
