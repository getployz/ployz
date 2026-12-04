import type { AutoDeployRule, RuleDraft, RuleView, Signed } from "@ployz/sdk";
import { PasskeyDeclined, signWithPasskey } from "#/modules/passkeys/passkey-statement";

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
export async function answerRule(draft: RuleDraft): Promise<Signed> {
  try {
    return await signWithPasskey(draft.body, "rule");
  } catch (error) {
    if (error instanceof PasskeyDeclined) throw new RuleRefused(error.message);
    if (error instanceof Error && error.name === "NotAllowedError") throw new RuleRefused("Your passkey didn't answer. Try again.");
    throw new RuleRefused("Your browser couldn't use a passkey here.");
  }
}
