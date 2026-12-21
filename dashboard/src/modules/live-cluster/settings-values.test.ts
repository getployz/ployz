import type { HealthcheckSpec, PreDeployHook } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { checkDraft, checkOf, hookDraft, hookOf } from "./settings-values";

type Words = readonly [string, ...string[]];

const hook = (command: Words): PreDeployHook =>
  ({ command: [...command], environment: { MODE: "migrate" }, privileged: null, timeout_millis: 300_000, user: "app" });

const check = (test: Words): HealthcheckSpec =>
  ({ state: "configured", test: [...test], interval_millis: 2_000, timeout_millis: 1_000, start_period_millis: 60_000, start_interval_millis: null, retries: 7 });

describe("settings a person edits", () => {
  it.each([
    ["an argv hook", ["bin/migrate", "--to", "latest version"]],
    ["setup commands run one by one", ["/bin/sh", "-c", 'for c do /bin/sh -c "$c" || exit; done', "sh", "rake db:migrate", "echo done"]],
    ["a shell line", ["/bin/sh", "-c", "rake db:migrate && echo 'it''s done'"]],
  ] as const)("keeps %s whole when only its timeout changes", (_, command) => {
    const was = hook(command);
    const next = hookOf({ ...hookDraft(was), timeout: "60" }, was);
    expect(next).toEqual({ ok: true, value: { ...was, timeout_millis: 60_000 } });
  });

  it("runs an edited pre-deploy command in a shell and keeps the hook's other fields", () => {
    const was = hook(["bin/migrate"]);
    const next = hookOf({ ...hookDraft(was), line: "bin/migrate --seed" }, was);
    expect(next).toEqual({ ok: true, value: { ...was, command: ["/bin/sh", "-c", "bin/migrate --seed"] } });
  });

  it.each([
    ["a CMD check", ["CMD", "curl", "-fsS", "http://localhost/it's up"]],
    ["a CMD-SHELL check", ["CMD-SHELL", "curl -fsS localhost/health || exit 1"]],
  ] as const)("keeps %s and its timings when only its timeout changes", (_, test) => {
    const was = check(test);
    const next = checkOf({ ...checkDraft(was, "8080"), timeout: "30" }, was, "8080");
    expect(next).toEqual({ ok: true, value: { ...was, start_period_millis: 30_000, deadline_millis: 30_000 } });
  });
});
