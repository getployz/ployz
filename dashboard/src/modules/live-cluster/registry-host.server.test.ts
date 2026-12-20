import { describe, expect, it } from "vitest";
import { privateAddress, registryHost } from "./registry-host.server";

describe("registryHost", () => {
  it("names the registry a tag pulls from, as Docker reads a reference", () => {
    expect(registryHost("nginx:1.29")).toBe("registry-1.docker.io");
    expect(registryHost("library/nginx")).toBe("registry-1.docker.io");
    expect(registryHost("ghcr.io/acme/web:1")).toBe("ghcr.io");
    expect(registryHost("registry.example.com:5000/web")).toBe("registry.example.com");
    expect(registryHost("localhost:5000/web")).toBe("localhost");
    expect(registryHost("10.0.0.5:5000/web:1")).toBe("10.0.0.5");
    expect(registryHost("[fd00::1]:5000/web")).toBe("fd00::1");
  });
});

describe("privateAddress", () => {
  it("refuses every address that reaches Cloud's own network instead of a registry", () => {
    for (const address of [
      "127.0.0.1", "10.1.2.3", "172.20.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "0.0.0.0",
      "::1", "::", "fd00::1", "fe80::1", "::ffff:127.0.0.1", "::ffff:169.254.169.254", "::ffff:a9fe:a9fe",
      "2002:a9fe:a9fe::1", "2002:7f00:1::", "::10.0.0.1", "::a00:1", "::127.0.0.1",
    ]) expect(privateAddress(address), address).toBe(true);
  });

  it("lets a public registry's address through", () => {
    for (const address of ["140.82.112.33", "54.236.113.205", "2606:50c0:8000::154", "2002:8c52:7021::1"]) expect(privateAddress(address), address).toBe(false);
  });
});
