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

it("shows a config's line-ending and bidi changes as visible marks, and offers the whole digest to copy", () => {
  render(<ChangeList draft={SENTRY} names={new Map()} />);
  fireEvent.click(screen.getByRole("button", { name: "Show web" }));
  fireEvent.click(screen.getByRole("button", { name: /View diff/ }));

  expect(screen.getByText(/deny all;\\u\{202e\}/)).toBeTruthy();
  expect(screen.getByText(/allow 10\.0\.0\.0\/8;\\r/)).toBeTruthy();
  expect(screen.getByRole("img", { name: "No newline at end of file" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Copy digest" }).getAttribute("title")).toBe(`sha256:65645c7bb6a0${"2".repeat(52)}`);
});

it("names the service a sealed value comes from, never its ID", () => {
  render(<ChangeList draft={SEALED_ELSEWHERE} names={new Map([[POSTGRES, "postgres"]])} />);
  fireEvent.click(screen.getByRole("button", { name: "Show web" }));

  expect(screen.getByText("as POSTGRES_PASSWORD from postgres")).toBeTruthy();
  expect(screen.queryByText(new RegExp(POSTGRES))).toBeNull();
});
