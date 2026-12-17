// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/react";
import type { Places } from "@ployz/sdk";
import { afterEach, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { VolumeRecovery } from "./VolumeRecovery";

afterEach(cleanup);

const places = (fields: Partial<Places>) =>
  asTestDouble<Places>()({ machine: null, server: null, in_use: null, mirrors: [], warning: null, usage: null, handed_to: null, silent: [], not_in_use: [], ...fields });

it.each([
  ["fsn-1", places({ silent: [asTestDouble<Places["silent"][number]>()({ server: "fsn-1" })] })],
  ["fsn-2", places({ handed_to: asTestDouble<NonNullable<Places["handed_to"]>>()({ server: "fsn-2", answering: false }) })],
] as const)("leaves the writer's state unknown while %s is silent", (server, where) => {
  render(<VolumeRecovery places={where} service="postgres" />);
  const alert = screen.getByRole("alert");
  expect(alert.textContent).toContain(server);
  expect(alert.textContent).toContain("postgres");
  expect(alert.textContent).not.toMatch(/is stopped|nothing lost/i);
  within(alert).getByText(/restore a backup into a new volume\./i);
  expect(within(alert).queryByRole("button")).toBeNull();
});
