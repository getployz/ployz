import { group, hex, postgres, service, template } from "../src/helpers.ts";

const db = postgres("postgres", { database: "umami" });

const app = service("umami", {
  image: "ghcr.io/umami-software/umami:postgresql-v2.17.0",
  template: { id: "umami", version: 1 },
  healthcheck: { path: "/api/heartbeat", timeoutSeconds: 60 },
  public: { port: 3000 },
  env: {
    PORT: "3000",
    DATABASE_TYPE: "postgresql",
    DATABASE_URL: db.env.DATABASE_URL!,
    APP_SECRET: hex(32),
  },
});

export default template({
  id: "umami",
  version: 1,
  appVersion: "2.17",
  name: "Umami",
  description: "Privacy-focused web analytics backed by PostgreSQL. Initial sign-in uses admin / umami; change it immediately in Settings after first sign-in.",
  category: "analytics",
  icon: "umami",
  services: [app, db.service],
  volumes: [db.volume],
  groups: [group("Umami", ["umami", "postgres"])],
});
