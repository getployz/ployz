// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { TokenItem } from "./tokens-settings";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const token = {
  name: "ci-deploy",
  scope: "Deploy staging",
  expires_at: "2027-01-01T00:00:00Z",
  expired: false,
  deploys_unasked: false,
  owner: { name: "Ada", email: "ada@example.test", you: true },
};

it("says whose a teammate's token is, unless its scope already names them", () => {
  const grace = { name: "Grace", email: "grace@example.test", you: false };
  const { rerender } = render(<TokenItem timeZone="UTC" token={token} onRevoke={vi.fn()} />);
  expect(screen.getByText(/^Deploy staging · Expires/)).toBeTruthy();
  rerender(<TokenItem timeZone="UTC" token={{ ...token, owner: grace }} onRevoke={vi.fn()} />);
  expect(screen.getByText(/^Deploy staging · by Grace · Expires/)).toBeTruthy();
  rerender(<TokenItem timeZone="UTC" token={{ ...token, scope: "Full as Grace", owner: grace }} onRevoke={vi.fn()} />);
  expect(screen.getByText(/^Full as Grace · Expires/)).toBeTruthy();
});

it("asks before revoking a token, and revokes only on confirm", async () => {
  const onRevoke = vi.fn();
  render(<TokenItem timeZone="UTC" token={token} onRevoke={onRevoke} />);
  fireEvent.click(screen.getByRole("button", { name: "Revoke" }));

  const dialog = await screen.findByRole("alertdialog", { name: "Revoke ci-deploy?" });
  expect(within(dialog).getByText("Anything using it stops working.")).toBeTruthy();
  expect(onRevoke).not.toHaveBeenCalled();

  fireEvent.click(within(dialog).getByRole("button", { name: "Revoke" }));
  expect(onRevoke).toHaveBeenCalledOnce();
});

it("keeps the token when the confirm is cancelled", async () => {
  const onRevoke = vi.fn();
  render(<TokenItem timeZone="UTC" token={token} onRevoke={onRevoke} />);
  fireEvent.click(screen.getByRole("button", { name: "Revoke" }));

  fireEvent.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Cancel" }));
  expect(onRevoke).not.toHaveBeenCalled();
});

it("shows a token's expiry as the day it falls on in the viewer's zone", () => {
  const { rerender } = render(<TokenItem timeZone="UTC" token={{ ...token, expires_at: "2026-12-05T02:00:00Z" }} onRevoke={vi.fn()} />);
  expect(screen.getByText("Deploy staging · Expires Dec 5, 2026")).toBeTruthy();
  rerender(<TokenItem timeZone="Pacific/Pago_Pago" token={{ ...token, expires_at: "2026-12-05T02:00:00Z" }} onRevoke={vi.fn()} />);
  expect(screen.getByText("Deploy staging · Expires Dec 4, 2026")).toBeTruthy();
});
