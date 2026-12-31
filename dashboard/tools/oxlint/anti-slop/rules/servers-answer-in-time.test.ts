import { RuleTester } from "oxlint/plugins-dev";
import { describe, it } from "vitest";

import { serversAnswerInTimeRule } from "./servers-answer-in-time.ts";

RuleTester.describe = describe;
RuleTester.it = it;

new RuleTester().run("servers-answer-in-time", serversAnswerInTimeRule, {
  valid: [
    { code: `const { answers, silent } = await askAll(fleet, "list_containers", {});` },
    { code: `const inspected = await within(machine.call("inspect", {}), ANSWER_MS);` },
    { code: `const changes = machine.stream("runtime_changes", {}, { signal });` },
    { code: `for (const server of fleet.reached) reads.push(async () => { await ask(server.machine, "inspect", {}); });` },
  ],
  invalid: [
    { code: `const rules = await server.machine.call("list_rules", {});`, errors: [{ messageId: "noLimit" }] },
    { code: `const changes = machine.stream("runtime_changes", {});`, errors: [{ messageId: "noSignal" }] },
    // readClusterName before this rule: a hung first Server kept the name from every other.
    {
      code: `for (const server of fleet.reached) {
        try {
          return (await ask(server.machine, "read_cluster_name", {})).name ?? null;
        } catch {
          continue;
        }
      }`,
      errors: [{ messageId: "oneAtATime" }],
    },
  ],
});
