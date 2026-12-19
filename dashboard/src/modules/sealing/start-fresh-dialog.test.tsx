// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { StartOverDialog } from "./start-fresh-dialog";

afterEach(cleanup);

const awaited = `${"A".repeat(42)}k=`;
function open(answer: { sealingKey: string | null }) {
  render(<StartOverDialog organizationSlug="acme" awaited={awaited} read={() => Promise.resolve(answer)} onClose={() => {}} />);
}

it.each([
  ["Cloud records no key", null],
  ["Cloud records another key", `${"B".repeat(43)}=`],
])("shows no start-over command when %s", async (_, sealingKey) => {
  open({ sealingKey });

  expect(await screen.findByText(/can't show a safe way to start over/)).toBeTruthy();
  expect(document.body.textContent).not.toContain("ployz server add");
});

it("names the exact line that abandons the awaited key", async () => {
  open({ sealingKey: awaited });

  expect(await screen.findByText(`ployz server add --command --reset --abandon-sealing-key ${awaited}`)).toBeTruthy();
});
