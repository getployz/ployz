import { useServiceFreeEffectRunner } from "#/test/service-free-effect-runner";
import { InngestTestEngine } from "@inngest/test";
import { Effect } from "effect";
import { Inngest } from "inngest";
import { describe, expect, it, vi } from "vitest";
import * as workspaceRepository from "#/modules/organization/organization-state.server";
import { createSyncOrganizationBillingStateFunction 
} from "./sync";

useServiceFreeEffectRunner();

vi.spyOn(workspaceRepository, "listOrganizationIds").mockImplementation(() =>
  Effect.succeed(["organization-1"]),
);

describe("billing sync Inngest adapter", () => {
  it("skips invalid organization identity through the actual function", async () => {
    const output = await new InngestTestEngine({
      function: createSyncOrganizationBillingStateFunction(
        new Inngest({ id: "test" }),
      ),
      events: [
        { name: "billing/organization-sync.requested", data: {} },
      ],
    }).execute();

    expect(output.result).toEqual({
      organizationId: null,
      hasActiveSubscription: false,
      skipped: true,
    });
    expect(output.ctx.step.run).not.toHaveBeenCalled();
  });
});
