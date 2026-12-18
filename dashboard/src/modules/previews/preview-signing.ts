import type { PreviewRuleQuery, PreviewRuleView, PreviewSettings, Signed } from "@ployz/sdk";
import type { QueryClient } from "@tanstack/react-query";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { ownerLookup } from "#/modules/deploy-approval/source-step";
import { type Approval, approve, type SessionOwner, type Signer } from "#/modules/passkeys/browser-session";
import { PasskeyDeclined } from "#/modules/passkeys/passkey-statement";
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

type Ready = Awaited<ReturnType<typeof signing>>;

const answer = (owner: SessionOwner | null, ready: Ready, purpose: "rule" | "commit", draft: (signer: Signer) => string): Promise<Approval<Signed>> =>
  approve({ owner, cluster: ready.cluster, purpose, signers: { witnessed: purpose }, passkeys: ready.passkeys ?? undefined, answer: (signer, sign) => sign(draft(signer)) });

const drafted = <T>(draft: () => T) => {
  try {
    return draft();
  } catch (error) {
    throw new PreviewSignRefused(error instanceof Error && error.message !== "" ? error.message : DRAFT);
  }
};

export type PreviewRuleDraft = { readonly body: string; readonly ready: Ready; readonly draft: (signer: Signer) => string };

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
  const terms = {
    cluster: ready.cluster,
    machines: [...machineIds(input.servers)].sort(),
    owner_id: owner.ownerId,
    new_rule: hex(crypto.getRandomValues(new Uint8Array(16))),
  };
  const draft = (signer: Signer) => drafted(() => previewRuleBody({ ...input.view, pins: ready.pins }, { ...terms, issued_at: Date.now(), signer })).body;
  return { body: draft("passkey"), ready, draft };
}

export const signPreviewRule = (owner: SessionOwner | null, draft: PreviewRuleDraft) => answer(owner, draft.ready, "rule", draft.draft);

export async function signPreviewEnd(organizationSlug: string, owner: SessionOwner | null, view: PreviewRuleView) {
  const ready = await signing(organizationSlug, view.namespace);
  const { previewRuleEndBody } = await import("@ployz/sdk/authority");
  return answer(owner, ready, "rule", (signer) => drafted(() => previewRuleEndBody(view, { issued_at: Date.now(), signer })).body);
}

export async function signCommitApproval(owner: SessionOwner | null, input: {
  readonly organizationSlug: string;
  readonly settings: PreviewSettings;
  readonly repositoryId: number;
  readonly commit: string;
  readonly namespace: string;
}) {
  const rule = ruleBody(input.settings.rule);
  if (rule === null) throw new PreviewSignRefused("Preview settings couldn't be read. Reload and try again.");
  const ready = await signing(input.organizationSlug, input.namespace);
  const { commitApprovalBody } = await import("@ployz/sdk/authority");
  return answer(owner, ready, "commit", (signer) => drafted(() => commitApprovalBody({
    cluster: ready.cluster,
    rule: rule.rule,
    generation: input.settings.generation,
    repository_id: input.repositoryId,
    commit: input.commit,
    namespace: input.namespace,
    issued_at: Date.now(),
    signer,
  })));
}
