import { mysql, template } from "../src/helpers.ts";

const db = mysql("mysql");

export default template({
  id: "mysql",
  version: 1,
  appVersion: "9.4",
  name: "MySQL",
  description: "Relational database with persistent volume and exported connection variables.",
  category: "database",
  icon: "mysql",
  services: [db.service],
  volumes: [db.volume],
});
