import { describe, expect, it } from "vitest";
import type { MachineId } from "@ployz/sdk";
import { Effect } from "effect";
import { MissingDataLossIdentities } from "#/modules/runtime/data-loss-confirm";
import { ServerLacks } from "#/modules/runtime/daemon-compat";
import { PloyzProviderError } from "#/modules/runtime/ployz.server";
import { asRemoveMachineOutcome } from "./machine-removal.server";

const identities = [
  {
    kind: "docker_volume" as const,
    id: {
      machine_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" as MachineId,
      name: "data",
    },
  },
];

describe("asRemoveMachineOutcome", () => {
  it("maps rust missing identities onto the Data Loss reopen path", async () => {
    await expect(
      Effect.runPromise(
        asRemoveMachineOutcome(
          Effect.fail(new MissingDataLossIdentities(identities)),
        ),
      ),
    ).resolves.toEqual({ kind: "missing_identities", identities });
  });

  it("ends on the Server's refusal instead of retrying it", async () => {
    const message = "Server two is the Server this connection entered by. No changes made.";
    await expect(
      Effect.runPromise(
        asRemoveMachineOutcome(
          Effect.fail(new PloyzProviderError({ operation: "remove machine membership", cause: { code: "conflict", message } })),
        ),
      ),
    ).resolves.toEqual({ kind: "refused", failureCode: "conflict", message });
  });

  it("ends on an enforcing Server's refusal instead of retrying it", async () => {
    const message = "This server leaves only when you approve it. Run ployz server rm from an approved device.";
    await expect(
      Effect.runPromise(
        asRemoveMachineOutcome(
          Effect.fail(new PloyzProviderError({ operation: "remove machine", cause: { code: "forbidden", message } })),
        ),
      ),
    ).resolves.toEqual({ kind: "refused", failureCode: "forbidden", message });
  });

  it("ends on a daemon that lacks the step, naming the Server", async () => {
    await expect(
      Effect.runPromise(
        asRemoveMachineOutcome(
          Effect.fail(new ServerLacks({ machineId: "machine-1", capability: "ployz.machine.forget.v1" })),
          [{ id: "machine-1", name: "fsn-1" }],
        ),
      ),
    ).resolves.toMatchObject({ kind: "refused", failureCode: "server_lacks" });
  });

  it("leaves any other failure to the step's retries", async () => {
    const exit = await Effect.runPromiseExit(
      asRemoveMachineOutcome(
        Effect.fail(new PloyzProviderError({ operation: "remove machine membership", cause: { code: "unavailable", message: "transport error" } })),
      ),
    );
    expect(exit._tag).toBe("Failure");
  });
});
