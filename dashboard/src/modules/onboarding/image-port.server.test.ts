import { describe, expect, it } from "vitest";
import { imageLocation, lowestTcpPort, publicHttps } from "./image-port.server";

describe("imageLocation", () => {
  it.each([
    ["nginx", { host: "registry-1.docker.io", repository: "library/nginx", reference: "latest" }],
    ["louislam/uptime-kuma:2", { host: "registry-1.docker.io", repository: "louislam/uptime-kuma", reference: "2" }],
    ["ghcr.io/acme/web:1.2@sha256:abc", { host: "ghcr.io", repository: "acme/web", reference: "sha256:abc" }],
    ["registry.internal:5000/web", null],
    ["169.254.169.254/latest", null],
  ])("reads %s", (image, location) => {
    expect(imageLocation(image)).toEqual(location);
  });
});

describe("lowestTcpPort", () => {
  it("takes the lowest TCP port and skips UDP", () => {
    expect(lowestTcpPort(["53/udp", "8080/tcp", "443/tcp"])).toBe(443);
    expect(lowestTcpPort(["53/udp"])).toBeNull();
    expect(lowestTcpPort([])).toBeNull();
  });
});

describe("publicHttps", () => {
  it.each([
    ["https://production.cloudfront.docker.com/blob", true],
    ["http://registry-1.docker.io/v2/", false],
    ["https://127.0.0.1/token", false],
    ["https://[::1]/token", false],
    ["https://169.254.169.254/latest", false],
    ["https://localhost/token", false],
  ])("%s is %s", (url, allowed) => {
    expect(publicHttps(new URL(url))).toBe(allowed);
  });
});
