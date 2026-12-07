import type { AutoDeployRule, RuleDraft, RuleView, Signed } from "@ployz/sdk";
import { type OnlyPasskey, passkeyDeclined, signWithPasskey } from "#/modules/passkeys/passkey-statement";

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

/** `draft`, answered by the person's passkey with a prompt of its own, ready to keep. */
export async function answerRule(draft: RuleDraft, only?: readonly OnlyPasskey[]): Promise<Signed> {
  try {
    return await signWithPasskey(draft.body, "rule", only);
  } catch (error) {
    throw passkeyDeclined(error);
  }
}
