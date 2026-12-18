import type { AutoDeployRule, RuleDraft, RuleView, Signed } from "@ployz/sdk";
import { approve } from "#/modules/passkeys/passkey-approval";
import type { OnlyPasskey } from "#/modules/passkeys/passkey-statement";

export class RuleRefused extends Error {}

/** What ployz-core said keeps the rule from being drafted, as the dialog shows it. */
const drafting = (message: string | null) => new RuleRefused(message || "This browser couldn't draft the rule. Try again.");

export async function draftEnd(view: RuleView, rule: AutoDeployRule, now = Date.now()): Promise<RuleDraft> {
  const { autoDeployRuleEndBody } = await import("@ployz/sdk/authority");
  try {
    return autoDeployRuleEndBody(view, { rule: rule.rule, issued_at: now, signer: "passkey" });
  } catch (error) {
    throw drafting(error instanceof Error ? error.message : null);
  }
}

export function approveRuleEnd(
  gate: { readonly passkeys: readonly OnlyPasskey[] } | null, view: RuleView, rule: AutoDeployRule, now?: number,
): Promise<Signed> {
  return approve({
    purpose: "rule", passkeys: gate?.passkeys,
    answer: async (sign) => sign((await draftEnd(view, rule, now ?? Date.now())).body),
  });
}
