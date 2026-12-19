import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { TriangleAlertIcon } from "lucide-react";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { keyHoldersQueryOptions, passkeyCopySetupQueryOptions } from "#/modules/sealing/recovery-copy.queries";
import { useKeepPasskeyCopy } from "#/modules/sealing/use-passkey-copy";

/** On every page while only the Servers hold the Sealing Key, since losing them then loses every secret and backup. */
export function KeyHoldersBanner({ organizationSlug }: { organizationSlug: string }) {
  const holders = useQuery(keyHoldersQueryOptions(organizationSlug)).data;
  const setup = useQuery({ ...passkeyCopySetupQueryOptions(organizationSlug), enabled: holders?.serversOnly === true }).data;
  const { keep, pending } = useKeepPasskeyCopy(organizationSlug);
  if (holders == null || !holders.serversOnly) return null;
  const passkey = setup?.passkeys[0];
  return (
    <div role="alert" className="flex shrink-0 items-center gap-3 border-b px-4 py-1.5 text-sm">
      <TriangleAlertIcon className="size-4 shrink-0 text-warning" />
      <span className="min-w-0 flex-1">Only your servers hold the Sealing Key. If they're lost, every secret and backup is lost.</span>
      {setup != null && passkey !== undefined
        ? (
          <Button variant="outline" size="sm" disabled={pending} onClick={() => void keep(setup, passkey)}>
            {pending ? <Spinner data-icon="inline-start" /> : null}
            Keep a copy on your passkey
          </Button>
        )
        : (
          <Button variant="outline" size="sm" render={<Link to="/cloud/$organizationSlug/~/security" params={{ organizationSlug }} hash="passkeys" />}>
            Add a passkey
          </Button>
        )}
    </div>
  );
}
