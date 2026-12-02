import type { DestinationRefused, OldCopy } from "@ployz/sdk";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";

/**
 * One copy of a Service moved to another Server, as its row moves: the click writes `pending`, the run claims it
 * `running` right before the Engine is asked, and the Engine's report ends it `moved`. The rest end it without a
 * report, each under an end code that decides its state.
 */
export const SERVICE_MOVE_STATES = ["pending", "running", "moved", "failed", "cancelled", "unknown"] as const;
export type ServiceMoveState = (typeof SERVICE_MOVE_STATES)[number];

export const SERVICE_MOVE_END_CODES = {
  /** The Engine said no before anything moved. */
  refused: "failed",
  /** It never asked the Engine. */
  not_started: "failed",
  /** Its run was cancelled before it asked the Engine. */
  cancelled: "cancelled",
  /** Its run was cancelled while the Engine moved the copy. */
  interrupted: "unknown",
  /** Cloud lost track of the move, or got no answer in time. */
  lost: "unknown",
} as const satisfies Record<string, Exclude<ServiceMoveState, "pending" | "running" | "moved">>;
export type ServiceMoveEndCode = keyof typeof SERVICE_MOVE_END_CODES;

export const SERVICE_MOVE_PENDING_LIMIT_MS = 15 * 60_000;
/** The longest Cloud waits on the Engine's answer. */
export const SERVICE_MOVE_CALL_LIMIT_MS = 60 * 60_000;
/** A row running past this lost its run: past the call's limit, so the sweep never ends a move still waiting on it. */
export const SERVICE_MOVE_RUNNING_LIMIT_MS = 2 * SERVICE_MOVE_CALL_LIMIT_MS;

export type ServiceMoveProgress = {
  readonly id: string;
  readonly state: ServiceMoveState;
  /** The Server it landed on, once moved. */
  readonly to: string | null;
  readonly endCode: ServiceMoveEndCode | null;
  readonly refusalMessage: string | null;
  /** The Server whose old copy the move couldn't confirm stopped. */
  readonly leftOn: string | null;
};

const LEFT: ReadonlySet<OldCopy["kind"]> = new Set(["running", "in", "not_routed", "unread"]);

/** Where a finished move left its old copy still standing, or null when it stopped or is gone. */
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

/** The header's badge while a move runs: `requested` is a click whose row hasn't arrived yet. */
export function moveBadge(latest: ServiceMoveProgress | null | undefined, requested: boolean): string | null {
  if (requested || (latest && active(latest))) return "Moving…";
  return null;
}

/** Why the latest move didn't land cleanly, or null. */
export function moveAlert(latest: ServiceMoveProgress | null | undefined) {
  if (!latest || active(latest) || latest.state === "cancelled") return null;
  if (latest.state === "moved") {
    return latest.leftOn === null ? null : { title: `Moved to ${latest.to}`, description: `The old copy on ${latest.leftOn} didn't stop.` };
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
