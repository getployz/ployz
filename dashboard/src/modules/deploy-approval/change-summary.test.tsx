// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { NEW_SERVICE, SEALED_ELSEWHERE } from "./approval-dialog.verify-fixture";
import { ChangeSummaryList } from "./change-summary";

afterEach(cleanup);

const POSTGRES = "bbfa50ed-4439-4583-816a-a4131eb8e1f0";

it("reads a draft in words, and shows the exact text the passkey signs from that same draft", () => {
  const draft = NEW_SERVICE;
  render(<ChangeSummaryList draft={draft} names={new Map()} />);

  expect(screen.getByText("ghcr.io/railwayapp-templates/postgres-ssl:18")).toBeTruthy();
  expect(screen.getByText("New, empty")).toBeTruthy();
  expect(screen.getByText("Default region")).toBeTruthy();
  expect(screen.queryByText(new RegExp(POSTGRES))).toBeNull();
  expect(screen.queryByText(/cloud\.ployz/)).toBeNull();

  fireEvent.click(screen.getByText("Exact text your passkey signs"));
  const exact = within(screen.getByRole("list", { name: "What your passkey signs" }));
  expect(exact.getAllByRole("listitem").map((item) => item.textContent)).toEqual(draft.lines);
  expect(draft.lines.join("\n")).toContain(POSTGRES);
});

it("names the service a sealed value comes from, never its ID", () => {
  render(<ChangeSummaryList draft={SEALED_ELSEWHERE} names={new Map([[POSTGRES, "postgres"]])} />);

  expect(screen.getByText("POSTGRES_PASSWORD from postgres")).toBeTruthy();
  expect(screen.queryByText(new RegExp(POSTGRES))).toBeNull();
});
