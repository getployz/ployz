import { expect, it } from "vitest";
import { type CrashMail, crashMail } from "#/modules/observe-ingest/crash-mail";

const SERVICE = "c".repeat(32);
const MACHINE = "a".repeat(32);
const WEB_1 = { machineId: MACHINE, name: "web-1" };

const mail = (overrides: Partial<CrashMail>) => crashMail({
  organization: { name: "Acme", slug: "acme" },
  service: "web",
  place: { project: "shop", environment: "production", serviceId: SERVICE },
  count: 1,
  last: { server: WEB_1, exitCode: 1, oom: false, at: new Date("2026-10-15T03:02:00Z") },
  origin: "https://ployz.dev",
  ...overrides,
});
const fact = (content: ReturnType<typeof crashMail>, label: string) => content.facts?.find((row) => row.label === label)?.value;

it("links the Server when Cloud can't place the service", () => {
  const unplaced = mail({ place: null });
  expect(unplaced).toMatchObject({
    subject: "web crashed",
    action: { label: "View server", url: `https://ployz.dev/cloud/acme/~/servers/${MACHINE}` },
  });
  expect(fact(unplaced, "Environment")).toBeUndefined();
});

it("escapes project and environment names in the link", () => {
  expect(mail({ place: { project: "my shop", environment: "pr/12", serviceId: SERVICE } }).action.url)
    .toBe(`https://ployz.dev/cloud/acme/my%20shop/pr%2F12/services/${SERVICE}?tab=monitoring`);
});
