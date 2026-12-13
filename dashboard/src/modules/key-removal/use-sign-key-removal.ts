import { useQueryClient } from "@tanstack/react-query";
import { signKeyRemovalServerFn } from "#/modules/key-removal/key-removal.functions";
import { type KeyRemoval, keyRemovalsQueryOptions } from "#/modules/key-removal/key-removal.queries";
import { approve } from "#/modules/passkeys/browser-session";

const WINDOW_MS = 10 * 60_000;

/** Signs the removal of a former member's keys with your passkey and hands it to Cloud, which delivers it to each Server. */
export function useSignKeyRemoval(organizationSlug: string) {
  const queryClient = useQueryClient();
  const options = keyRemovalsQueryOptions(organizationSlug);
  return async (removal: KeyRemoval, cluster: string) => {
    const { passkeyRemovalSteps } = await import("@ployz/sdk/authority");
    const now = Date.now();
    const draft = passkeyRemovalSteps({
      cluster, keys: removal.keys, operation: crypto.randomUUID().replaceAll("-", ""), issued_at: now, expires_at: now + WINDOW_MS,
    });
    const { answer: bundle } = await approve({ owner: null, cluster, purpose: "workflow", signers: "passkey", answer: (_, sign) => sign(draft.bundle) });
    const steps = draft.steps.map((body) => JSON.stringify({ body, signatures: [], proposal: bundle }));
    const view = await signKeyRemovalServerFn({ data: { organizationSlug, userId: removal.userId, steps } });
    queryClient.setQueryData(options.queryKey, view);
    return view.removals.find((row) => row.userId === removal.userId) ?? null;
  };
}

/** After `email` was removed, signs the removal of their keys when Cloud found any to sign. */
export function useSignAfterRemoval(organizationSlug: string) {
  const queryClient = useQueryClient();
  const sign = useSignKeyRemoval(organizationSlug);
  return async (email: string) => {
    const view = await queryClient.fetchQuery({ ...keyRemovalsQueryOptions(organizationSlug), staleTime: 0 });
    const removal = view.removals.find((row) => row.email === email && !row.signed && row.keys.length > 0);
    if (removal === undefined || view.cluster === null) return;
    await sign(removal, view.cluster);
  };
}
