import { describe, expect, it } from "vitest";
import { callbackUrl, loginPlace } from "./login-gate";

const CLUSTER = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=";
// The fragment ployzd's sign-in page writes (ingress/login_tests.rs).
const SERVER_LINK = `#host=grafana.acme.com&cluster=${encodeURIComponent(CLUSTER)}&to=%2Fadmin%3Ftab%3Dusers`;

describe("loginPlace", () => {
  it("reads the sign-in a Server's link names", () => {
    expect(loginPlace(SERVER_LINK)).toEqual({ host: "grafana.acme.com", cluster: CLUSTER, to: "/admin?tab=users" });
  });

  it("reads a one-label host, which a Server's domain may be", () => {
    expect(loginPlace(`#host=grafana&cluster=${encodeURIComponent(CLUSTER)}`)?.host).toBe("grafana");
  });

  it.each([
    ["no host", `#cluster=${encodeURIComponent(CLUSTER)}`],
    ["a host with a path", `#host=evil.com%2Fx&cluster=${encodeURIComponent(CLUSTER)}`],
    ["a host with a port", `#host=evil.com%3A444&cluster=${encodeURIComponent(CLUSTER)}`],
    ["a host with credentials", `#host=a%40evil.com&cluster=${encodeURIComponent(CLUSTER)}`],
    ["a host ending in a dot", `#host=grafana.&cluster=${encodeURIComponent(CLUSTER)}`],
    ["no cluster", "#host=grafana.acme.com"],
    ["a cluster that isn't a key", "#host=grafana.acme.com&cluster=abc"],
  ])("refuses %s", (_, fragment) => {
    expect(loginPlace(fragment)).toBeNull();
  });

  it.each(["//evil.com", "/\\evil.com", "https://evil.com", "admin", "/a b"])("lands on / rather than %s", (to) => {
    expect(loginPlace(`#host=grafana.acme.com&cluster=${encodeURIComponent(CLUSTER)}&to=${encodeURIComponent(to)}`)?.to).toBe("/");
  });
});

describe("callbackUrl", () => {
  it("hands the approval only to the named host's own callback page, in the fragment ployz open uses", () => {
    const place = loginPlace(SERVER_LINK);
    if (place === null) throw new Error("the Server's link didn't parse");
    const approval = { body: "{}", signatures: [], assertions: [] };
    const url = new URL(callbackUrl(place, approval));
    expect(`${url.origin}${url.pathname}${url.search}`).toBe("https://grafana.acme.com/.ployz/callback");
    const fragment = new URLSearchParams(url.hash.slice(1));
    const json = atob((fragment.get("approval") ?? "").replace(/-/g, "+").replace(/_/g, "/"));
    expect(JSON.parse(json)).toEqual(approval);
    expect(fragment.get("to")).toBe("/admin?tab=users");
  });
});
