// Write src/test/durations.json from the JUnit reports Cloud's test legs upload (cloud-test-results-*), so
// `pnpm test --shard` keeps balancing the legs by how long each file takes: node scripts/test-durations.mjs junit.xml...
import { readFileSync, writeFileSync } from "node:fs";

const durations = {};
for (const report of process.argv.slice(2)) {
  for (const [, file, seconds] of readFileSync(report, "utf8").matchAll(/<testsuite name="([^"]+)"[^>]*\btime="([\d.]+)"/g)) {
    durations[file] = Math.round(Number(seconds) * 10) / 10;
  }
}
const sorted = Object.fromEntries(Object.entries(durations).sort(([a], [b]) => a.localeCompare(b)));
writeFileSync(new URL("../src/test/durations.json", import.meta.url), `${JSON.stringify(sorted, null, 2)}\n`);
