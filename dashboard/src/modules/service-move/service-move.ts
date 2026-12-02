import type { DestinationRefused, OldCopy } from "@ployz/sdk";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";

export const SERVICE_MOVE_STATES = ["pending", "running", "moved", "failed", "cancelled", "unknown"] as const;
export type ServiceMoveState = (typeof SERVICE_MOVE_STATES)[number];

export const SERVICE_MOVE_END_CODES = {
  refused: "failed",
  not_started: "failed",
  cancelled: "cancelled",
  interrupted: "unknown",
  lost: "unknown",
} as const satisfies Record<string, Exclude<ServiceMoveState, "pending" | "running" | "moved">>;
export type ServiceMoveEndCode = keyof typeof SERVICE_MOVE_END_CODES;

export const SERVICE_MOVE_PENDING_LIMIT_MS = 15 * 60_000;
export const SERVICE_MOVE_CALL_LIMIT_MS = 60 * 60_000;
export const SERVICE_MOVE_RUNNING_LIMIT_MS = 2 * SERVICE_MOVE_CALL_LIMIT_MS;

export type ServiceMoveProgress = {
  readonly id: string;
  readonly state: ServiceMoveState;
  readonly landedOn: string | null;
  readonly endCode: ServiceMoveEndCode | null;
  readonly refusalMessage: string | null;
  readonly leftOn: string | null;
};

const LEFT: ReadonlySet<OldCopy["kind"]> = new Set(["running", "in", "not_routed", "unread"]);

export const leftOn = (report: { readonly from: { readonly name: string }; readonly old: OldCopy }) =>
  LEFT.has(report.old.kind) ? report.from.name : null;

export const DESTINATION_REFUSED = {
  here: "Runs here",
  role_off: "Not taking services",
  down: "Down",
  unreached: "Unreachable",
  outside_rows: "Outside its replicas",
  outside_regions: "Outside its regions",
  needs_upgrade: "Needs upgrade",
  no_room: "No room",
} as const satisfies Record<DestinationRefused, string>;

const active = (move: ServiceMoveProgress) => move.state === "pending" || move.state === "running";

export function moveBadge(latest: ServiceMoveProgress | null | undefined, awaitingRow: boolean): string | null {
  if (awaitingRow || (latest && active(latest))) return "Moving…";
  return null;
}

export function moveAlert(latest: ServiceMoveProgress | null | undefined) {
  if (!latest || active(latest) || latest.state === "cancelled") return null;
  if (latest.state === "moved") {
    return latest.leftOn === null ? null : { title: `Moved to ${latest.landedOn}`, description: `The old copy on ${latest.leftOn} didn't stop.` };
  }
  if (latest.state === "unknown") return { title: "Move didn't finish", description: `Check where it runs before moving it again.` };
  return { title: "Move failed", description: latest.refusalMessage ?? "The move never started. Try again." };
}

export const MoveServiceInput = Schema.Struct({
  organizationSlug: Schema.NonEmptyString,
  environmentId: Schema.NonEmptyString,
  service: Schema.NonEmptyString,
  from: rustMachineIdSchema,
  to: rustMachineIdSchema,
  requestId: Schema.String.check(Schema.isPattern(/^[A-Za-z0-9_-]{8,64}$/)),
});
