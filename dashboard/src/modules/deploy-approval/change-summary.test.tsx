// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { SEALED_ELSEWHERE, SENTRY } from "./approval-dialog.verify-fixture";
import { ChangeList } from "./change-summary";

afterEach(cleanup);

const POSTGRES = "bbfa50ed-4439-4583-816a-a4131eb8e1f0";

it("shows a service's risky changes before it is opened, and the rest under Show", () => {
  render(<ChangeList draft={SENTRY} names={new Map()} />);

  expect(screen.getByText("Open paths")).toBeTruthy();
  expect(screen.getByText("+/webhook/*")).toBeTruthy();
  expect(screen.queryByText("nginx:1.28-alpine")).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "Show web" }));
  expect(screen.getByText("nginx:1.28-alpine")).toBeTruthy();
  expect(screen.getByText("65645c7")).toBeTruthy();
  expect(screen.queryByText("First signed version")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Show worker" }));
  expect(screen.getByText("First signed version")).toBeTruthy();
  expect(screen.queryByText(/[{[]"/)).toBeNull();
});

it("names the service a sealed value comes from, never its ID", () => {
  render(<ChangeList draft={SEALED_ELSEWHERE} names={new Map([[POSTGRES, "postgres"]])} />);
  fireEvent.click(screen.getByRole("button", { name: "Show web" }));

  expect(screen.getByText("as POSTGRES_PASSWORD from postgres")).toBeTruthy();
  expect(screen.queryByText(new RegExp(POSTGRES))).toBeNull();
});
