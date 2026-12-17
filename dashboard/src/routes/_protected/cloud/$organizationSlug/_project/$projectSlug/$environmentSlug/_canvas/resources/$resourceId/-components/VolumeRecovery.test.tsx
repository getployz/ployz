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
  ["its home goes silent", places({ silent: [asTestDouble<Places["silent"][number]>()({ server: "fsn-1" })] }), "fsn-1 isn't answering · postgres is stopped"],
  ["the Server it was handed to goes silent", places({ handed_to: asTestDouble<NonNullable<Places["handed_to"]>>()({ server: "fsn-2", answering: false }) }),
    "postgres is stopped: handed to fsn-2, which isn't answering"],
])("offers no way past a writer that may still write when %s", (_, where, title) => {
  render(<VolumeRecovery places={where} service="postgres" />);
  const alert = screen.getByRole("alert");
  within(alert).getByText(title);
  within(alert).getByText(/restore a backup into a new volume\.$/);
  expect(within(alert).queryByRole("button")).toBeNull();
});
