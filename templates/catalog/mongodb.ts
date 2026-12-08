import { mongodb, template } from "../src/helpers.ts";

const db = mongodb("mongodb");

export default template({
  id: "mongodb",
  version: 1,
  appVersion: "8.0",
  name: "MongoDB",
  description: "A document database for apps that store flexible JSON-like data.",
  category: "database",
  icon: "mongodb",
  services: [db.service],
  volumes: [db.volume],
});
