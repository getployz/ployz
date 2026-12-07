/**
 * Preview settings signed in this browser: the preview rule is drafted with the ployz-core code the Servers check, and
 * the person's passkey answers it with a prompt of its own. Turning previews off signs the rule's ending generation.
 * A pull request from a fork, or by someone outside the organization, deploys one commit at a time: the person's
 * passkey approves that commit for that preview. Cloud only relays the views and the answers; each Server checks them.
 */
import type { PreviewRuleQuery, PreviewRuleView, PreviewSettings, Signed } from "@ployz/sdk";
import type { QueryClient } from "@tanstack/react-query";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { ownerLookup } from "#/modules/deploy-approval/source-step";
import { PasskeyDeclined, passkeyDeclined, signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { type Problem, refusalProblem } from "#/modules/passkeys/passkey-trouble";
import { StoreRefused } from "#/lib/refusal";
import { preparePreviewSigningServerFn } from "./preview-sign.functions";
import { writeFailure } from "./preview-writes";
import { ruleBody } from "./previews.contract";

/** Why Preview settings weren't signed, in words the sheet shows as they are. */
export class PreviewSignRefused extends Error {}

export const answerLost = <T>(error: T) =>
  !(error instanceof StoreRefused) && !(error instanceof PasskeyDeclined) && !(error instanceof PreviewSignRefused);

export function previewProblem<T>(error: T): Problem {
  if (error instanceof PasskeyDeclined) return error.problem;
  if (error instanceof StoreRefused) return { ...refusalProblem(error), message: writeFailure(error) };
  return { message: error instanceof PreviewSignRefused ? error.message : writeFailure(error) };
}

const DRAFT = "This browser couldn't draft the preview rule. Try again.";

const machineIds = Schema.decodeUnknownSync(Schema.Array(rustMachineIdSchema));

const hex = (bytes: Uint8Array) => [...bytes].map((byte) => byte.toString(16).padStart(2, "0")).join("");

async function signing(organizationSlug: string, namespace: string, ruleQuery?: PreviewRuleQuery) {
  const ready = await preparePreviewSigningServerFn({ data: { organizationSlug, namespace, ruleQuery } });
  if (ready.kind === "refused") throw ready.passkey === undefined ? new PreviewSignRefused(ready.message) : new PasskeyDeclined(ready);
  return ready;
}

async function answer(body: string, passkeys: Awaited<ReturnType<typeof signing>>["passkeys"], purpose: "rule" | "commit" = "rule"): Promise<Signed> {
  try {
    return await signWithPasskey(body, purpose, passkeys ?? undefined);
  } catch (error) {
    throw passkeyDeclined(error);
  }
}

const drafted = <T>(draft: () => T) => {
  try {
    return draft();
  } catch (error) {
    throw new PreviewSignRefused(error instanceof Error && error.message !== "" ? error.message : DRAFT);
  }
};

export type PreviewRuleDraft = { readonly body: string; readonly passkeys: Awaited<ReturnType<typeof signing>>["passkeys"] };

export async function draftPreviewRule(input: {
  readonly organizationSlug: string;
  readonly queryClient: QueryClient;
  readonly query: PreviewRuleQuery;
  readonly view: PreviewRuleView;
  readonly repositoryId: number;
  readonly servers: readonly string[];
}): Promise<PreviewRuleDraft> {
  const ready = await signing(input.organizationSlug, input.view.namespace, input.query);
  const owner = await ownerLookup(input.queryClient, input.organizationSlug)(input.query.repository, input.repositoryId);
  if ("problem" in owner) throw new PreviewSignRefused(owner.problem);
  const { previewRuleBody } = await import("@ployz/sdk/authority");
  const draft = drafted(() => previewRuleBody({ ...input.view, pins: ready.pins }, {
    cluster: ready.cluster,
    machines: [...machineIds(input.servers)].sort(),
    owner_id: owner.ownerId,
    new_rule: hex(crypto.getRandomValues(new Uint8Array(16))),
    issued_at: Date.now(),
    signer: "passkey",
  }));
  return { body: draft.body, passkeys: ready.passkeys };
}

export const signPreviewRule = (draft: PreviewRuleDraft): Promise<Signed> => answer(draft.body, draft.passkeys);

/** The ending generation of the preview rule `view` keeps, answered by the person's passkey. */
export async function signPreviewEnd(organizationSlug: string, view: PreviewRuleView): Promise<Signed> {
  const ready = await signing(organizationSlug, view.namespace);
  const { previewRuleEndBody } = await import("@ployz/sdk/authority");
  const draft = drafted(() => previewRuleEndBody(view, { issued_at: Date.now(), signer: "passkey" }));
  return answer(draft.body, ready.passkeys);
}

/**
 * `commit` of a pull request approved for its one preview, in `namespace`, under the preview rule `settings` keep,
 * answered by the person's passkey. A later commit needs its own.
 */
export async function signCommitApproval(input: {
  readonly organizationSlug: string;
  readonly settings: PreviewSettings;
  readonly repositoryId: number;
  readonly commit: string;
  readonly namespace: string;
}): Promise<Signed> {
  const rule = ruleBody(input.settings.rule);
  if (rule === null) throw new PreviewSignRefused("Preview settings couldn't be read. Reload and try again.");
  const ready = await signing(input.organizationSlug, input.namespace);
  const { commitApprovalBody } = await import("@ployz/sdk/authority");
  const body = drafted(() => commitApprovalBody({
    cluster: ready.cluster,
    rule: rule.rule,
    generation: input.settings.generation,
    repository_id: input.repositoryId,
    commit: input.commit,
    namespace: input.namespace,
    issued_at: Date.now(),
    signer: "passkey",
  }));
  return answer(body, ready.passkeys, "commit");
}
