// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { typedSecrets } from "./typed-secrets";

describe("typedSecrets", () => {
  it("keeps a typed secret out of every storage and the history state", () => {
    typedSecrets.keep("env", "gitea", "ADMIN_PASSWORD", "correct horse battery staple");
    expect(typedSecrets.get("env", "gitea", "ADMIN_PASSWORD")).toBe("correct horse battery staple");
    const persisted = [
      JSON.stringify(window.history.state ?? null),
      ...Object.values({ ...window.localStorage }),
      ...Object.values({ ...window.sessionStorage }),
      document.cookie,
    ].join("\n");
    expect(persisted).not.toContain("correct horse battery staple");
    typedSecrets.forget("env", "gitea", "ADMIN_PASSWORD");
    expect(typedSecrets.get("env", "gitea", "ADMIN_PASSWORD")).toBeUndefined();
  });

  it("waits for a value that keeps the input's rules", () => {
    const awaiting = [{ service: "web", key: "ADMIN_PASSWORD", input: "install:ADMIN_PASSWORD", rules: { minLength: 12 } }];
    expect(typedSecrets.ready(awaiting, new Map())).toBe(false);
    expect(typedSecrets.ready(awaiting, new Map([["install:ADMIN_PASSWORD", "short"]]))).toBe(false);
    expect(typedSecrets.ready(awaiting, new Map([["install:ADMIN_PASSWORD", "long-enough-pass"]]))).toBe(true);
  });
});
