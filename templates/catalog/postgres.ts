import { postgres, template } from "../src/helpers.ts";

const db = postgres("postgres");

export default template({
  id: "postgres",
  version: 1,
  appVersion: "18",
  name: "PostgreSQL",
  description: "Relational database with SSL enabled, persistent volume, and exported connection variables.",
  category: "database",
  icon: "postgres",
  services: [db.service],
  volumes: [db.volume],
});
