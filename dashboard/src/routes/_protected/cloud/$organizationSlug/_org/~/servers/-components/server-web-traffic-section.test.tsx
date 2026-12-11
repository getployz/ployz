// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { ServerWebTrafficSection } from "./server-web-traffic-section";

afterEach(cleanup);

const section = (view: Parameters<typeof ServerWebTrafficSection>[0]["view"]) =>
  render(<ServerWebTrafficSection view={view} onTurnOn={() => {}} onAskOff={() => {}} unavailable={null} gate={{ allowed: true, reason: undefined }} />);

it("never says your domains point at a Server with no public IP", () => {
  section({ kind: "on", address: null });
  expect(screen.getByText("No public IP yet, so your domains don’t point here.")).toBeTruthy();
  cleanup();
  section({ kind: "failed", want: "off", on: true, reason: "why", address: null });
  expect(screen.getByText("Your domains don’t point here.")).toBeTruthy();
  cleanup();
  section({ kind: "on", address: "203.0.113.10" });
  expect(screen.getByText("Your domains point at 203.0.113.10.")).toBeTruthy();
  cleanup();
  section({ kind: "off" });
  expect(screen.queryByText(/point/)).toBeNull();
});

it("shows a role on with no web server running as such, with no failure and no Retry, since it may still be starting", () => {
  section({ kind: "down" });
  expect(screen.getByText("The web server isn’t running, so your domains don’t point here.")).toBeTruthy();
  expect(screen.queryByText(/Couldn’t/)).toBeNull();
  expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  expect(screen.getByRole("switch", { name: "Takes web traffic" }).getAttribute("aria-checked")).toBe("true");
  expect(screen.getByRole("switch", { name: "Takes web traffic" }).hasAttribute("disabled")).toBe(false);
});

