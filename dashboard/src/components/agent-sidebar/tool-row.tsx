import type { ToolCallPart, ToolResultPart } from "@tanstack/ai-client";
import { Option, Schema } from "effect";
import { CircleCheckIcon, CircleSlashIcon, CircleXIcon } from "lucide-react";
import { type DeploymentLight, DeploymentStatusIcon } from "#/components/deployment-status-icon";
import { Spinner } from "#/components/ui/spinner";
import { TraceDescription, TraceIcon, TraceLine, TraceTitle } from "#/components/ui/trace";

/** Where an operation an agent started stands. */
type RunState = "accepted" | "running" | "done" | "failed" | "unknown" | "superseded";

const RUN_STATES = {
  accepted: { light: "queued", label: "Queued" },
  running: { light: "deploying", label: "Running" },
  done: { light: "deployed", label: "Done" },
  failed: { light: "failed", label: "Failed" },
  unknown: { light: "unknown", label: "Unknown" },
  superseded: { light: "cancelled", label: "Superseded" },
} as const satisfies Record<RunState, { light: DeploymentLight; label: string }>;

const Ran = Schema.Struct({
  ok: Schema.Literal(true),
  value: Schema.Struct({
    at: Schema.String,
    run: Schema.String,
    state: Schema.Literals(["accepted", "running", "done", "failed", "unknown", "superseded"] satisfies readonly RunState[]),
  }),
});
const Refused = Schema.Struct({
  ok: Schema.Literal(false),
  refusal: Schema.Struct({
    code: Schema.String,
    message: Schema.String,
    details: Schema.optional(Schema.NullOr(Schema.Struct({ approval: Schema.optional(Schema.Struct({ reason: Schema.NullOr(Schema.String) })) }))),
  }),
});
const Cancelled = Schema.Struct({ ok: Schema.Literal(false), cancelled: Schema.Literal(true) });
const Outcome = Schema.Union([Ran, Refused, Cancelled]);
type Outcome = typeof Outcome.Type;
type Run = typeof Ran.Type["value"];

/** A tool's answer as the sidebar draws it: the call's own output, or the result part's JSON text after a reload. */
export function toolOutcome(call: ToolCallPart, result: ToolResultPart | undefined): Option.Option<Outcome> {
  const decoded = Schema.decodeUnknownOption(Outcome)(call.output);
  if (Option.isSome(decoded) || result === undefined) return decoded;
  return Schema.decodeUnknownOption(Schema.fromJsonString(Outcome))(result.content);
}

/** One tool call as a Trace line: its command, ticked when done, dimmed when cancelled, red with its reason when refused. */
export function ToolStep({ name, outcome, done }: { name: string; outcome: Option.Option<Outcome>; done: boolean }) {
  const command = `ployz ${name.replaceAll("_", " ")}`;
  const answer = Option.getOrUndefined(outcome);
  if (answer === undefined || answer.ok) {
    return (
      <TraceLine status={done ? undefined : "running"}>
        <TraceIcon>{done ? <CircleCheckIcon /> : <Spinner />}</TraceIcon>
        <TraceTitle className="font-mono">{command}</TraceTitle>
      </TraceLine>
    );
  }
  if ("cancelled" in answer) {
    return (
      <TraceLine status="pending">
        <TraceIcon><CircleSlashIcon /></TraceIcon>
        <TraceTitle className="font-mono">{command}</TraceTitle>
        <TraceDescription>cancelled</TraceDescription>
      </TraceLine>
    );
  }
  return (
    <div className="flex flex-col gap-1">
      <TraceLine status="error">
        <TraceIcon><CircleXIcon /></TraceIcon>
        <TraceTitle className="font-mono">{command}</TraceTitle>
      </TraceLine>
      <p>{refusalReason(answer.refusal)}</p>
    </div>
  );
}

function refusalReason({ code, message, details }: typeof Refused.Type["refusal"]): string {
  return code === "approval_denied" ? `Denied${details?.approval?.reason ? `: ${details.approval.reason}` : "."}` : message;
}

export function ToolCard({ outcome }: { outcome: Option.Option<Outcome> }) {
  const answer = Option.getOrUndefined(outcome);
  if (answer === undefined || !answer.ok) return null;
  return <OperationCard run={answer.value} />;
}

export function OperationCard({ run }: { run: Run }) {
  const { light, label } = RUN_STATES[run.state];
  return (
    <div className="flex items-center gap-2 rounded-lg border px-2.5 py-1.5 text-xs [&_svg]:size-4 [&_svg]:shrink-0">
      <DeploymentStatusIcon status={light} />
      <span className="min-w-0 flex-1 truncate"><span className="font-medium">{label}</span>{" · "}<span>{run.run}</span></span>
      <span className="text-muted-foreground">{run.at}</span>
    </div>
  );
}
