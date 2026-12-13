import { migrateDatabase, runWorker } from "#/worker/worker.server";
import { exitOnBadConfig } from "#/server/config.server";

exitOnBadConfig();
if (process.argv.includes("--migrate")) {
  try {
    await migrateDatabase();
  } catch (error) {
    console.error("Database migration failed.", error);
    process.exitCode = 1;
  }
} else {
  try {
    await runWorker();
  } catch (error) {
    console.error("Inngest worker failed.", error);
    process.exitCode = 1;
  }
}
