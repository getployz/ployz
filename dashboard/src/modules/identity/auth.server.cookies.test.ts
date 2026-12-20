import { getCookies } from "better-auth/cookies";
import { expect, it } from "vitest";
import { secureCookies } from "#/modules/identity/auth.server";

const sessionCookie = (appUrl: string) => {
  const url = new URL(appUrl);
  return getCookies({
    baseURL: { allowedHosts: [url.host], protocol: "auto" },
    advanced: { useSecureCookies: secureCookies(url) },
  }).sessionToken;
};

// #5531: a self-hosted Cloud on plain http set a __Secure- cookie, which browsers refuse, so no one stayed signed in.
it("prefixes the session cookie and marks it Secure only when Cloud is served over https", () => {
  const http = sessionCookie("http://192.168.1.20:3000");
  expect(http.name).toBe("better-auth.session_token");
  expect(http.attributes.secure).toBe(false);

  const https = sessionCookie("https://cloud.example.test");
  expect(https.name).toBe("__Secure-better-auth.session_token");
  expect(https.attributes.secure).toBe(true);
});
