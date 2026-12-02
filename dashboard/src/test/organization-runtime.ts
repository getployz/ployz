import { Effect } from "effect";
import {
  clusterRead,
  RUNTIME_ROWS_TIMEOUT_MS,
  type OrganizationRuntimeService,
  type PairingChanges,
  type RuntimeRowsRead,
} from "#/modules/runtime/organization-runtime.server";

/** The pairing change reader for runtimes whose tests never change the pairing. */
export const noPairingChanges: PairingChanges = {
  current: Effect.succeed("0"),
  changedSince: () => Effect.succeed({ cursor: "0", changed: false }),
};

/** A stubbed runtime whose rows are read through its own `open`, one session per read, as before reads shared one. */
export const withRows = <S extends Pick<OrganizationRuntimeService, "open">>(runtime: S): S & Pick<OrganizationRuntimeService, "rows"> => ({
  ...runtime,
  rows: (organizationId) => Effect.scoped(Effect.gen(function* () {
    const session = yield* runtime.open(organizationId);
    if (session.status === "no_connection") return { kind: "unpaired" } satisfies RuntimeRowsRead;
    if (session.status === "unreachable") return { kind: "unreachable" } satisfies RuntimeRowsRead;
    return { kind: "rows", view: yield* session.connected.runtimeRows(RUNTIME_ROWS_TIMEOUT_MS).pipe(clusterRead) } satisfies RuntimeRowsRead;
  })),
});
