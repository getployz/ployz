import { useMutation } from "@tanstack/react-query";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import { keepInstallCodeServerFn, mintInstallCodeServerFn } from "#/modules/machines/add-server/install-code.functions";
import { refusalFor } from "#/modules/organization/permissions";

export const ADD_SERVERS_REFUSED = refusalFor("servers:add", "add servers");

export function useMintInstallCode(organizationSlug: string) {
  return useMutation({
    mutationFn: ({ servers, resume }: { readonly servers: number; readonly resume: boolean }) =>
      mintInstallCodeServerFn({ data: { organizationSlug, servers, resume } }),
    onError: (cause) => toast.error(toErrorMessage(cause, "Couldn't make the install command.")),
  });
}

/** Marks a copied code, so the next card leaves it working for the script it went into. */
export function useKeepInstallCode(organizationSlug: string) {
  return useMutation({ mutationFn: (id: string) => keepInstallCodeServerFn({ data: { organizationSlug, id } }) });
}
