import { mysql, template } from "../src/helpers.ts";

const db = mysql("mysql");

export default template({
  id: "mysql",
  version: 1,
  appVersion: "9.4",
  name: "MySQL",
  description: "A relational database for apps such as Ghost, WordPress and Laravel.",
  category: "database",
  icon: "mysql",
  services: [db.service],
  volumes: [db.volume],
});
