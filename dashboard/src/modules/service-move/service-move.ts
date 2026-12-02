import type { DestinationRefused, OldCopy } from "@ployz/sdk";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { serviceSetting } from "#/modules/config-store/catalog";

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
/** `ployz_core::ACK_WAIT`: how long retirement waits for the routes to drop an old copy. */
const ACK_WAIT_MS = 5 * 60_000;
/**
 * A move past its deadline can still be retiring its old copy, which may take the longest stop grace a Service can set
 * plus the ack wait. Only past all of that is its call surely gone.
 */
export const SERVICE_MOVE_RUNNING_LIMIT_MS = SERVICE_MOVE_CALL_LIMIT_MS + serviceSetting("stopGracePeriod").maximum * 1000 + ACK_WAIT_MS + 15 * 60_000;

export type ServiceMoveProgress = {
  readonly id: string;
  readonly state: ServiceMoveState;
  readonly landedOn: string | null;
  readonly from: string | null;
  readonly old: OldCopy["kind"] | null;
  readonly endCode: ServiceMoveEndCode | null;
  readonly refusalMessage: string | null;
};

export const DESTINATION_REFUSED = {
  here: "Runs here",
  unanswered: "A server didn't answer",
  unfinished: "Another move isn't finished",
  source_needs_upgrade: "Source needs upgrade",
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

const UNCONFIRMED = "Couldn't confirm the move";

export function moveAlert(latest: ServiceMoveProgress | null | undefined) {
  if (!latest || active(latest) || latest.state === "cancelled") return null;
  if (latest.state === "failed") return { title: "Move failed", description: latest.refusalMessage ?? "The move never started. Try again." };
  if (latest.state === "unknown") return { title: UNCONFIRMED, description: "Check where it runs before moving it again." };
  const { landedOn, from } = latest;
  switch (latest.old) {
    case "stopped":
    case null:
      return null;
    case "running":
      return { title: `Moved to ${landedOn}`, description: `Couldn't confirm the old copy on ${from} stopped.` };
    case "in":
      return { title: UNCONFIRMED, description: `The old copy still serves on ${from}. Move it again to finish.` };
    case "not_routed":
      return { title: UNCONFIRMED, description: `The old copy on ${from} is out of routing but not removed. Move it again to finish.` };
    case "gone":
      return { title: UNCONFIRMED, description: `The old copy on ${from} is gone.` };
    case "unread":
      return { title: UNCONFIRMED, description: `Couldn't read the old copy on ${from}. Move it again.` };
  }
}

export const MoveServiceInput = Schema.Struct({
  organizationSlug: Schema.NonEmptyString,
  environmentId: Schema.NonEmptyString,
  service: Schema.NonEmptyString,
  from: rustMachineIdSchema,
  to: rustMachineIdSchema,
  requestId: Schema.String.check(Schema.isPattern(/^[A-Za-z0-9_-]{8,64}$/)),
});
