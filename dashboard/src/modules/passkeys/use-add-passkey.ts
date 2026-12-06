import { startRegistration } from "@simplewebauthn/browser";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { isPublicError } from "#/lib/error-message";
import { organizationKeys } from "#/modules/organization/organization-state.queries";
import { beginPasskeyServerFn, finishPasskeyServerFn } from "#/modules/passkeys/passkeys.functions";

/**
 * Adds a passkey for the signed-in person: the browser makes it, Cloud files it (`filing`). `failure` is Cloud's refusal as it
 * reads, or "browser" when the browser couldn't make one. Every read of your passkeys, and the Organization state
 * whose gate waits on one, reads again before `onAdded`, also after a failure, since Cloud may have filed it and lost only its answer.
 */
export function useAddPasskey(options: { readonly onAdded?: () => void } = {}) {
  const queryClient = useQueryClient();
  const [failure, setFailure] = useState<string | null>(null);
  const [filing, setFiling] = useState(false);
  const add = useMutation({
    mutationFn: async () => {
      const optionsJSON = await beginPasskeyServerFn();
      const response = await startRegistration({ optionsJSON });
      setFiling(true);
      return finishPasskeyServerFn({ data: { response: JSON.stringify(response) } });
    },
    onMutate: () => {
      setFailure(null);
      setFiling(false);
    },
    onError: (error) => setFailure(isPublicError(error) && error.code === "CONFLICT" ? error.message : "browser"),
    onSettled: async (_data, error) => {
      await queryClient.cancelQueries({ queryKey: ["passkeys"] });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["passkeys"] }),
        queryClient.invalidateQueries({ queryKey: organizationKeys.all, refetchType: "all" }),
      ]);
      setFiling(false);
      if (error === null) options.onAdded?.();
    },
  });
  return { add, failure, filing };
}
