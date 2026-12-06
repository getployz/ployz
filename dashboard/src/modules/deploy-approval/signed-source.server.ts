import "@tanstack/react-start/server-only";
import { createHash } from "node:crypto";
import type { PostedVersion, RuleSourceView, SavedRule } from "@ployz/sdk";
import { Option, Schema } from "effect";

const SourceRef = Schema.Struct({
  proposal: Schema.optional(Schema.Struct({ operation: Schema.String, index: Schema.Number })),
  services: Schema.Array(Schema.Struct({ name: Schema.String })),
});
const BundleSteps = Schema.Struct({
  operation: Schema.String,
  steps: Schema.Array(Schema.Struct({ index: Schema.Number, kind: Schema.String, digest: Schema.String })),
});
const BranchRule = Schema.Struct({
  ended: Schema.optional(Schema.Boolean),
  source: Schema.Struct({ repository_id: Schema.Number, branch: Schema.String }),
  services: Schema.Array(Schema.Struct({ name: Schema.String })),
});
const decodeSource = Schema.decodeUnknownOption(Schema.fromJsonString(SourceRef));
const decodeBranchRule = Schema.decodeUnknownOption(Schema.fromJsonString(BranchRule));
const decodeBundle = Schema.decodeUnknownOption(Schema.fromJsonString(BundleSteps));

/**
 * The Services `saved` approves, when its body is the Source step its own bundle lists at the place the body names, and
 * that bundle is the one each of `versions` was signed under; null when it isn't, so a rule changed or swapped in after
 * the tap is refused before the Store keeps it. Each Server checks the bundle's signature itself: this only stops a
 * Deploy whose rule they would all refuse.
 */
export function sourceServices({ rule }: SavedRule, versions: readonly PostedVersion[]): ReadonlySet<string> | null {
  const body = Option.getOrNull(decodeSource(rule.body));
  const signed = rule.proposal?.body;
  const bundle = signed === undefined ? null : Option.getOrNull(decodeBundle(signed));
  if (body?.proposal === undefined || bundle === null || bundle.operation !== body.proposal.operation) return null;
  if (versions.some(({ statement }) => statement.proposal?.body !== signed)) return null;
  const { index } = body.proposal;
  const step = bundle.steps[index];
  const digest = createHash("sha256").update(rule.body).digest("hex");
  return step?.index === index && step.kind === "source" && step.digest === digest ? new Set(body.services.map(({ name }) => name)) : null;
}

/** The Services a rule a Device signed builds: each it names whose source is still the rule's repository and branch. */
export function deviceRuleCovers({ rule }: SavedRule, sources: readonly RuleSourceView[]): ReadonlySet<string> {
  const body = Option.getOrNull(decodeBranchRule(rule.body));
  if (body === null || body.ended === true) return new Set();
  const tracks = (name: string) => sources.some((source) => (source.service === name || (source.shared_by ?? []).includes(name))
    && source.repository_id === body.source.repository_id && source.branch === body.source.branch);
  return new Set(body.services.map(({ name }) => name).filter(tracks));
}
