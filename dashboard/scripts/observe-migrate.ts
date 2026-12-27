import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const url = process.env["OBSERVE_CLICKHOUSE_URL"];
if (!url) {
  console.log("OBSERVE_CLICKHOUSE_URL is not set; skipping the observe ClickHouse migration.");
  process.exit(0);
}

const user = process.env["CLICKHOUSE_USER"] ?? "default";
const password = process.env["CLICKHOUSE_PASSWORD"] ?? "";
const dir = process.env["OBSERVE_DDL_DIR"] ?? "observe/clickhouse";
const authorization = `Basic ${Buffer.from(`${user}:${password}`).toString("base64")}`;

async function run(statement: string) {
  const response = await fetch(url!, { method: "POST", headers: { authorization }, body: statement });
  if (!response.ok) throw new Error(`ClickHouse refused a statement (${response.status}): ${(await response.text()).trim()}\n${statement}`);
  return (await response.text()).trim();
}

await run("CREATE DATABASE IF NOT EXISTS otel");
const files = readdirSync(dir).filter((name) => name.endsWith(".sql")).sort();
for (const file of files) {
  // A line holding only `;` ends a statement, so a statement may hold semicolons of its own. `-- only when: <query>`, among the comments it starts with, runs it only if the query answers 1.
  const statements = readFileSync(join(dir, file), "utf8").replaceAll("\r\n", "\n").split(/^;$/m).map((s) => s.trim()).filter((s) => s !== "");
  let skipped = 0;
  for (const statement of statements) {
    const comments = /^(?:--.*\n|[ \t]*\n)*/.exec(statement)?.[0] ?? "";
    const conditions = [...comments.matchAll(/^-- only when:(.*)$/gm)].map((match) => (match[1] ?? "").trim());
    if (conditions.length > 1) throw new Error(`${file} has a statement with ${conditions.length} \`only when\` lines, not one:\n${statement}`);
    const answer = conditions[0] === undefined ? "1" : await run(conditions[0]);
    if (answer !== "0" && answer !== "1") throw new Error(`${file} has an \`only when\` query that answered ${JSON.stringify(answer)}, not 0 or 1:\n${conditions[0]}`);
    if (answer === "1") await run(statement);
    else skipped += 1;
  }
  console.log(`applied ${file} (${statements.length} statements${skipped > 0 ? `, ${skipped} not needed` : ""})`);
}
