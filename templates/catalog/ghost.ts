import { group, mysql, service, template, volume } from "../src/helpers.ts";

const db = mysql("mysql", { database: "ghost" });

const app = service("ghost", {
  image: "ghost:5.118-alpine",
  template: { id: "ghost", version: 1 },
  startCommand:
    'sh -c \'export url="$GHOST_URL" database__client=mysql database__connection__host="$GHOST_DB_HOST" database__connection__port="$GHOST_DB_PORT" database__connection__user="$GHOST_DB_USER" database__connection__password="$GHOST_DB_PASSWORD" database__connection__database="$GHOST_DB_NAME"; exec docker-entrypoint.sh node current/index.js\'',
  healthcheck: { path: "/ghost/api/admin/site/", timeoutSeconds: 60 },
  public: { port: 2368 },
  env: {
    NODE_ENV: "production",
    PORT: "2368",
    GHOST_URL: "https://${{ PLOYZ_PUBLIC_DOMAIN }}",
    GHOST_DB_HOST: db.env.MYSQLHOST!,
    GHOST_DB_PORT: db.env.MYSQLPORT!,
    GHOST_DB_USER: db.env.MYSQLUSER!,
    GHOST_DB_PASSWORD: db.env.MYSQLPASSWORD!,
    GHOST_DB_NAME: db.env.MYSQLDATABASE!,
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
