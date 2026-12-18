// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { StartOverDialog } from "./start-fresh-dialog";

afterEach(cleanup);

const awaited = `${"A".repeat(42)}k=`;
const secretKey = { project: "shop", environment: "production", service: "api", key: "SECRET_KEY" };

function open(answer: { values: (typeof secretKey)[]; sealingKey: string | null }) {
  render(<StartOverDialog organizationSlug="acme" awaited={awaited} read={() => Promise.resolve(answer)} onClose={() => {}} />);
}

it.each([
  ["Cloud records no key", null],
  ["Cloud records another key", `${"B".repeat(43)}=`],
])("shows no start-over command when %s", async (_, sealingKey) => {
  open({ values: [secretKey], sealingKey });

  expect(await screen.findByText(/can't show a safe way to start over/)).toBeTruthy();
  expect(document.body.textContent).not.toContain("ployz server add");
  expect(screen.queryByText("SECRET_KEY")).toBeNull();
});

it.each([
  ["lists the values to set again", [secretKey]],
  ["names the key to abandon even when nothing is sealed", []],
])("%s, with the exact line that abandons the awaited key", async (_, values) => {
  open({ values, sealingKey: awaited });

  expect(await screen.findByText(`ployz server add --command --reset --abandon-sealing-key ${awaited}`)).toBeTruthy();
  expect(screen.queryByText("SECRET_KEY") !== null).toBe(values.length > 0);
});
