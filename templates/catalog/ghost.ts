import { group, mysql, service, template, volume } from "../src/helpers.ts";

const db = mysql("mysql", { database: "ghost" });

const app = service("ghost", {
  image: "ghost:5.118-alpine",
  template: { id: "ghost", version: 1 },
  healthcheck: { path: "/ghost/api/admin/site/", timeoutSeconds: 60 },
  public: { port: 2368 },
  env: {
    NODE_ENV: "production",
    URL: "https://${{ PLOYZ_PUBLIC_DOMAIN }}",
    DATABASE__CLIENT: "mysql",
    DATABASE__CONNECTION__HOST: db.env.MYSQLHOST!,
    DATABASE__CONNECTION__PORT: db.env.MYSQLPORT!,
    DATABASE__CONNECTION__USER: db.env.MYSQLUSER!,
    DATABASE__CONNECTION__PASSWORD: db.env.MYSQLPASSWORD!,
    DATABASE__CONNECTION__DATABASE: db.env.MYSQLDATABASE!,
  },
});

export default template({
  id: "ghost",
  version: 1,
  appVersion: "5.118",
  name: "Ghost",
  description: "Publishing platform and CMS backed by MySQL and persistent content storage.",
  category: "cms",
  icon: "ghost",
  services: [app, db.service],
  volumes: [
    volume("ghost-content", [{ service: "ghost", path: "/var/lib/ghost/content" }]),
    db.volume,
  ],
  groups: [group("Ghost", ["ghost", "mysql"])],
});
