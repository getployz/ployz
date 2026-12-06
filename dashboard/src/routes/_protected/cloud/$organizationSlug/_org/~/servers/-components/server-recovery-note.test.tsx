// @vitest-environment jsdom
import { cleanup, render } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { ServerRecoveryNote } from "./server-recovery-note";

afterEach(cleanup);

const publicKey = `${"A".repeat(43)}=`;

it("tells the user how to unlock sealed values only while the Cluster's Sealing Key awaits recovery", () => {
  const { container, rerender } = render(<ServerRecoveryNote sealing={{ kind: "awaits_recovery", public_key: publicKey }} />);
  expect(container.textContent).toBe("Sealed values are lockedRun sudo ployz recover on this server with your recovery code.");
  rerender(<ServerRecoveryNote sealing={{ kind: "held", public_key: publicKey }} />);
  expect(container.textContent).toBe("");
  rerender(<ServerRecoveryNote sealing={null} />);
  expect(container.textContent).toBe("");
});
