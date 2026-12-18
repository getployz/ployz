// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { ManagedDomainDialog } from "./ManagedDomain";

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
});

it("a refused subdomain shows core's reason, not the schema's", async () => {
  render(
    <ManagedDomainDialog managed={{ prefix: "web", targetPort: null }} clusterDomain="example.ployz.app" takenPrefixes={[]}
      defaultTargetPort={null} onClose={vi.fn()} onSubmit={vi.fn()} />,
  );
  const subdomain = screen.getByLabelText("Subdomain");
  fireEvent.change(subdomain, { target: { value: "-bad-" } });
  fireEvent.blur(subdomain);
  await waitFor(() => expect(screen.getByRole("button", { name: "Save domain" }).hasAttribute("disabled")).toBe(true));
  const errors = [...document.querySelectorAll('[data-slot="field-error"]')].map((node) => node.textContent);
  expect(errors.length).toBe(1);
  expect(errors[0]).toMatch(/DNS label/u);
});

it("says a blank port uses the Service's PORT and what it is", async () => {
  render(
    <ManagedDomainDialog managed={{ prefix: "web", targetPort: null }} clusterDomain="example.ployz.app" takenPrefixes={[]}
      defaultTargetPort={8080} onClose={vi.fn()} onSubmit={vi.fn()} />,
  );
  expect(screen.getByText("Leave blank to use this service's PORT variable, 8080.")).toBeTruthy();
  expect(screen.queryByText(/listens on/u)).toBeNull();
  const port = screen.getByLabelText(/port/iu);
  fireEvent.change(port, { target: { value: "70000" } });
  fireEvent.blur(port);
  await waitFor(() => expect(screen.getByText("Enter a port between 1 and 65535, or leave it blank.")).toBeTruthy());
});

it.each([
  ["starts behind it", false, { kind: "set", login: { userHeader: "X-Other" } }],
  ["stays public when turned off", true, { kind: "remove" }],
])("given a login another domain gained while it was open, a generated domain %s", async (_, turnOff, login) => {
  const onSubmit = vi.fn();
  const dialog = (loginFrom: { hostname: string; login: { userHeader: string } } | null) => (
    <ManagedDomainDialog mode="generate" choosePrefix loginFrom={loginFrom} managed={{ prefix: "web-2", targetPort: null }}
      clusterDomain="example.ployz.app" takenPrefixes={["web"]} defaultTargetPort={null} onClose={vi.fn()} onSubmit={onSubmit} />
  );
  const { rerender } = render(dialog(null));
  fireEvent.change(screen.getByLabelText("Subdomain"), { target: { value: "shop" } });
  rerender(dialog({ hostname: "acme.com", login: { userHeader: "X-User" } }));
  if (turnOff) fireEvent.click(screen.getByRole("switch", { name: "Require Ployz login" }));
  rerender(dialog({ hostname: "acme.com", login: { userHeader: "X-Other" } }));
  const save = screen.getByRole("button", { name: "Generate Domain" });
  await waitFor(() => expect(save.hasAttribute("disabled")).toBe(false));
  fireEvent.click(save);
  await waitFor(() => expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ prefix: "shop" }), login));
});
