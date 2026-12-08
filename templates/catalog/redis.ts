import { redis, template } from "../src/helpers.ts";

const db = redis("redis");

export default template({
  id: "redis",
  version: 1,
  appVersion: "8.2",
  name: "Redis",
  description: "An in-memory data store for caching, queues and sessions.",
  category: "database",
  icon: "redis",
  services: [db.service],
  volumes: [db.volume],
});
