import { execFileSync } from "node:child_process";
import { describe, expect, it } from "vitest";
import { installCodeLines } from "./install-code";

const code = { code: "abcd-efgh", cloudOrigin: "https://cloud.example", ployzVersion: "1.2.3", ingressClosed: false };

/** The runcmd items of user data this function writes: plain one-line items and `- |` block scalars. */
function runcmd(cloudInit: string): string[] {
  const [header, list, ...rest] = cloudInit.split("\n");
  expect([header, list]).toEqual(["#cloud-config", "runcmd:"]);
  const items: string[] = [];
  for (const line of rest) {
    if (line === "  - |") items.push("");
    else if (line.startsWith("  - ")) items.push(line.slice(4));
    else if (line.startsWith("    ")) items[items.length - 1] += `${line.slice(4)}\n`;
    else if (line !== "") throw new Error(`not a runcmd line: ${line}`);
  }
  return items;
}

describe("installCodeLines", () => {
  it("writes the join line alone by default", () => {
    const { shell, cloudInit } = installCodeLines(code);
    expect(shell).toBe("curl -fsSL https://ployz.sh | sh -s -- 1.2.3 join abcd-efgh --cloud-url 'https://cloud.example'");
    expect(cloudInit).toBe(`#cloud-config\nruncmd:\n  - ${shell}`);
  });

  it("runs security updates and swap before the join line when asked", () => {
    const { shell, cloudInit } = installCodeLines(code, { hostDefaults: true });
    const items = runcmd(cloudInit);
    expect(items).toHaveLength(3);
    expect(items.at(-1)).toBe(shell);
    for (const script of items) execFileSync("sh", ["-n"], { input: script });
  });
});
