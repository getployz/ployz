import type { AutoDeployRule, RuleDraft, RuleView, Signed } from "@ployz/sdk";
import { type Approval, approve, type SessionOwner, type Signer } from "#/modules/passkeys/browser-session";
import type { OnlyPasskey } from "#/modules/passkeys/passkey-statement";

export class RuleRefused extends Error {}

/** What ployz-core said keeps the rule from being drafted, as the dialog shows it. */
const drafting = (message: string | null) => new RuleRefused(message || "This browser couldn't draft the rule. Try again.");

export async function draftEnd(view: RuleView, rule: AutoDeployRule, now = Date.now(), signer: Signer = "passkey"): Promise<RuleDraft> {
  const { autoDeployRuleEndBody } = await import("@ployz/sdk/authority");
  try {
    return autoDeployRuleEndBody(view, { rule: rule.rule, issued_at: now, signer });
  } catch (error) {
    throw drafting(error instanceof Error ? error.message : null);
  }
}

export function approveRuleEnd(
  owner: SessionOwner | null, gate: { readonly cluster: string; readonly passkeys: readonly OnlyPasskey[] } | null, view: RuleView, rule: AutoDeployRule, now?: number,
): Promise<Approval<Signed>> {
  return approve({
    owner, cluster: gate?.cluster ?? null, purpose: "rule", passkeys: gate?.passkeys, signers: { witnessed: "rule" },
    answer: async (signer, sign) => sign((await draftEnd(view, rule, now ?? Date.now(), signer)).body),
  });
}
