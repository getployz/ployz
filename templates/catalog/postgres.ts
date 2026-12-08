import { postgres, template } from "../src/helpers.ts";

const db = postgres("postgres");

export default template({
  id: "postgres",
  version: 1,
  appVersion: "18",
  name: "PostgreSQL",
  description: "A relational database for most web apps, with SSL on by default.",
  category: "database",
  icon: "postgres",
  services: [db.service],
  volumes: [db.volume],
});
