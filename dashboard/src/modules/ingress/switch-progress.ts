import { type ClusterIngressObservation, holdingCount, type LatestDoorsChange } from "#/modules/ingress/doors";
import { DOORS_STAGES, type DoorsStage, type DoorsWant } from "#/modules/ingress/doors.states";

export type StepState = "waiting" | "running" | "done" | "failed";

/** One step of a switch as the page lists it, from the stages the switch's row records. */
export type SwitchStep = { readonly stage: DoorsStage; readonly label: string; readonly state: StepState; readonly detail: string | null };

const LABELS = {
  tunnel: { opening: "Connect servers to Cloudflare", moving: "Move addresses", closing: "Close ports 80 and 443" },
  public: { opening: "Open ports 80 and 443", moving: "Move addresses back", closing: "Disconnect the tunnel" },
} as const satisfies Record<DoorsWant, Record<DoorsStage, string>>;

/** How many servers taking web traffic hold `door`, while every one was seen. */
const serversWith = (observed: ClusterIngressObservation | null, door: "public" | "tunnel") =>
  observed === null || observed.partial || observed.servers.length === 0 ? null : { holding: holdingCount(observed.servers, door), of: observed.servers.length };

/**
 * The switch's steps, each with its state as the row says and what one look at the Servers shows of it. A pending
 * switch runs its first step; a failed one fails the stage the row stopped at, the opening step when it stopped
 * before any. `moved` is how many of the moving addresses the Servers serve under the new name, when known.
 */
export function switchSteps(change: LatestDoorsChange, observed: ClusterIngressObservation | null, moved: { readonly served: number; readonly total: number } | null): SwitchStep[] {
  const want = change.want;
  const at = change.state === "pending" ? 0
    : change.state === "finished" ? DOORS_STAGES.length
    : DOORS_STAGES.indexOf(change.stage ?? "opening");
  const opening = serversWith(observed, want);
  const closing = serversWith(observed, want === "tunnel" ? "public" : "tunnel");
  const details = {
    opening: opening === null ? null : `${opening.holding} of ${opening.of} servers`,
    moving: moved === null || moved.total === 0 ? null : `${moved.served} of ${moved.total} live`,
    closing: closing === null ? null : `${closing.of - closing.holding} of ${closing.of} servers`,
  } satisfies Record<DoorsStage, string | null>;
  return DOORS_STAGES.map((stage, index) => ({
    stage,
    label: LABELS[want][stage],
    state: index < at ? "done" : index > at ? "waiting" : change.state === "failed" ? "failed" : "running",
    detail: index === at && change.state !== "failed" ? details[stage] : null,
  }));
}
