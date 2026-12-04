import "@tanstack/react-start/server-only";
import type { PreviewRuleQuery } from "@ployz/sdk";
import { Effect } from "effect";
import { callStore } from "#/modules/config-store/config-store.server";
import type { Actor } from "#/modules/identity/actor";
import { gate } from "#/modules/deploy-approval/deploy-tap.server";
import { requireAccess } from "#/modules/organization/access.server";
import { pinImageDigests } from "#/modules/runtime/ployz.server";
import { readClusterSealing } from "#/modules/sealing/cluster-sealing.server";
import { previewRuleQuery } from "./previews.contract";

/** What each Server that enforces device approval needs to take a preview rule a passkey signed. */
const PREVIEW_RULE_NEEDS = ["ployz.container.deploy-rule.v1", "ployz.container.preview-rule.v1"];

/**
 * What signing Preview settings, or a commit a preview deploys, needs: the Cluster's key the rule names and the person's passkeys every enforcing
 * Server trusts (null when none enforces, so any passkey answers), and for a rule, the digest each tag it runs pins to.
 * Anything else is why it can't, in words the sheet shows.
 */
export type PreviewSigning =
  | { readonly kind: "refused"; readonly message: string }
  | {
    readonly kind: "ready";
    readonly cluster: string;
    readonly passkeys: readonly { readonly credentialId: string; readonly code: string }[] | null;
    readonly pins: Readonly<Record<string, string>>;
  };

const DIGEST = "Couldn't look up an image's digest. Try again.";

export const preparePreviewSigning = Effect.fn("PreviewSigning.prepare")(function* (actor: Actor, input: {
  readonly organizationSlug: string;
  /** The start-from's Namespace, whose Containers the Servers list. */
  readonly namespace: string;
  /** The preview rule being signed, whose tags Cloud reads from the Store itself, never from the browser. */
  readonly rule?: PreviewRuleQuery;
}) {
  const access = yield* requireAccess(actor, input.organizationSlug, "changes:deploy");
  if (access.kind !== "member") return { kind: "refused", message: "Ask a member of your organization to approve this." } satisfies PreviewSigning;
  let tags: string[] = [];
  if (input.rule !== undefined) {
    const read = yield* callStore(access.organization.id, actor.userId, { operation: "read", query: previewRuleQuery(input.rule) },
      { approval: "not_required", permissions: access.permissions, environment: access.environment });
    if (!read.ok) return { kind: "refused", message: read.refusal.message } satisfies PreviewSigning;
    const images = new Set(read.value.images.map((image) => image.service));
    tags = [...new Set(read.value.target.filter((spec) => images.has(spec.name)).map((spec) => spec.container.image)
      .filter((image) => !image.includes("@sha256:")))];
  }
  const tap = yield* gate(actor.userId, access.organization.id, tags, {
    namespace: input.namespace, parents: Effect.succeed({}), needs: PREVIEW_RULE_NEEDS,
  });
  if (tap.kind === "refused") return tap satisfies PreviewSigning;
  if (tap.kind === "ready") return { kind: "ready", cluster: tap.cluster, passkeys: tap.passkeys, pins: tap.pins } satisfies PreviewSigning;
  // No Server checks approvals: the rule still names the Cluster's key, as Cloud recorded it.
  const sealing = yield* readClusterSealing(access.organization.id);
  if (sealing.state !== "ready") return { kind: "refused", message: "Add a server first." } satisfies PreviewSigning;
  const pinned = tags.length === 0 ? [] : yield* pinImageDigests(tags).pipe(Effect.orElseSucceed(() => null));
  if (pinned === null) return { kind: "refused", message: DIGEST } satisfies PreviewSigning;
  const pins = Object.fromEntries(pinned.map(({ tag, image }) => [tag, image]));
  return { kind: "ready", cluster: sealing.publicKey, passkeys: null, pins } satisfies PreviewSigning;
});
