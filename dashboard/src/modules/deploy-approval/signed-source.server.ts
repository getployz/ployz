import "@tanstack/react-start/server-only";
import type { RuleSourceView, SavedRule } from "@ployz/sdk";
import { Option, Schema } from "effect";

const BranchRule = Schema.Struct({
  ended: Schema.optional(Schema.Boolean),
  source: Schema.Struct({ repository_id: Schema.Number, branch: Schema.String }),
  services: Schema.Array(Schema.Struct({ name: Schema.String })),
});
const decodeBranchRule = Schema.decodeUnknownOption(Schema.fromJsonString(BranchRule));
/** The Services a rule a Device signed builds: each it names whose source is still the rule's repository and branch. */
export function deviceRuleCovers({ rule }: SavedRule, sources: readonly RuleSourceView[]): ReadonlySet<string> {
  const body = Option.getOrNull(decodeBranchRule(rule.body));
  if (body === null || body.ended === true) return new Set();
  const tracks = (name: string) => sources.some((source) => (source.service === name || (source.shared_by ?? []).includes(name))
    && source.repository_id === body.source.repository_id && source.branch === body.source.branch);
  return new Set(body.services.map(({ name }) => name).filter(tracks));
}
