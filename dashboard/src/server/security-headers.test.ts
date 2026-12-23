import { describe, expect, it } from "vitest";
import { MARKETING_CONTENT_SECURITY_POLICY, secureHeaders } from "./security-headers";

function directives(policy: string | null): Map<string, string[]> {
  return new Map(
    (policy ?? "").split(";").map((directive) => {
      const [name = "", ...sources] = directive.trim().split(/\s+/);
      return [name, sources];
    }),
  );
}

const securedPolicy = (own: HeadersInit = {}) => {
  const headers = new Headers(own);
  secureHeaders(headers, "bm9uY2U=");
  return directives(headers.get("content-security-policy"));
};

describe("security headers", () => {
  it.each([
    ["our pages", securedPolicy()],
    ["marketing pages", directives(MARKETING_CONTENT_SECURITY_POLICY)],
  ])("keeps %s unframeable, their base fixed and their images on our origin and GitHub avatars", (_pages, policy) => {
    expect(policy.get("img-src")).toEqual(["'self'", "data:", "blob:", "https://avatars.githubusercontent.com"]);
    expect(policy.get("frame-ancestors")).toEqual(["'none'"]);
    expect(policy.get("object-src")).toEqual(["'none'"]);
    expect(policy.get("base-uri")).toEqual(["'none'"]);
    expect(policy.has("default-src")).toBe(false);
  });

  it("runs only scripts that carry the response's nonce and what they load", () => {
    expect(securedPolicy().get("script-src")).toEqual(["'nonce-bm9uY2U='", "'strict-dynamic'", "'wasm-unsafe-eval'"]);
  });

  it("keeps the policy a handler wrote for its own page", () => {
    expect(securedPolicy({ "content-security-policy": "default-src 'none'" })).toEqual(new Map([["default-src", ["'none'"]]]));
  });
});
