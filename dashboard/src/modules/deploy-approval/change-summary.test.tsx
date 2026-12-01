// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { NEW_SERVICE, SEALED_ELSEWHERE } from "./approval-dialog.verify-fixture";
import { ChangeList } from "./change-summary";

afterEach(cleanup);

const POSTGRES = "bbfa50ed-4439-4583-816a-a4131eb8e1f0";

it("shows data that needs a yes before any service is opened", () => {
  const confirm = "postgres: pgdata at /var/lib/postgresql/data keeps the data from the backup of 1 Dec";
  render(<ChangeList draft={{ ...NEW_SERVICE, confirm: [confirm] }} names={new Map()} />);

  expect(screen.getByText(confirm)).toBeTruthy();
  expect(screen.queryByText("ghcr.io/railwayapp-templates/postgres-ssl:18")).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "Show postgres" }));
  expect(screen.getByText("ghcr.io/railwayapp-templates/postgres-ssl:18")).toBeTruthy();
  expect(screen.getByText("New, empty")).toBeTruthy();
  expect(screen.queryByText(new RegExp(POSTGRES))).toBeNull();
  expect(screen.queryByText(/cloud\.ployz/)).toBeNull();
});

it("names the service a sealed value comes from, never its ID", () => {
  render(<ChangeList draft={SEALED_ELSEWHERE} names={new Map([[POSTGRES, "postgres"]])} />);
  fireEvent.click(screen.getByRole("button", { name: "Show web" }));

  expect(screen.getByText("POSTGRES_PASSWORD from postgres")).toBeTruthy();
  expect(screen.queryByText(new RegExp(POSTGRES))).toBeNull();
});
