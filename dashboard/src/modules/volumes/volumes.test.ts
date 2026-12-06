import type { FailoverChoice } from "@ployz/sdk";
import { expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { failoverOffer } from "#/modules/volumes/volumes";

const choice = (fields: Partial<FailoverChoice>) => asTestDouble<FailoverChoice>()(fields);
const PAST = "an earlier start went past machine-3, so retire its old copy there first";

it("offers the newest Mirror that can take over, past a newer one an earlier start went past", () => {
  const offer = failoverOffer([choice({ server_name: "machine-3", blocked: PAST }), choice({ server_name: "machine-1" })]);
  expect(offer?.kind === "restore" && offer.choice.server_name).toBe("machine-1");
});

it("gives the Servers' reason instead of a restore when every Mirror is blocked", () => {
  expect(failoverOffer([choice({ server_name: "machine-3", blocked: PAST })]))
    .toEqual({ kind: "blocked", reason: "An earlier start went past machine-3, so retire its old copy there first." });
});
