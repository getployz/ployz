/** @data-source remote: which of the signed-in user's Organizations and Environments owns a hostname, prefetched by the sign-in page and kept no longer than it is open */
import { queryOptions } from "@tanstack/react-query";
import { findLoginDomainServerFn } from "./login-gate.functions";

export function loginDomainQueryOptions(hostname: string) {
  return queryOptions({
    queryKey: ["login-domain", hostname] as const,
    queryFn: () => findLoginDomainServerFn({ data: { hostname } }),
    staleTime: 0,
  });
}
