import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { CopyBlock } from "#/modules/machines/add-server/copy-block";
import { askTrustServerFn } from "./passkeys.functions";
import { passkeysQueryOptions, type PasskeyRow, trustedEverywhere } from "./passkeys.queries";

/** Asks the Organization's owners and admins to trust `passkey`; once asked, says so. */
export function AskToBeTrusted({ organizationSlug, passkey }: { organizationSlug: string; passkey: Pick<PasskeyRow, "code" | "asked"> }) {
  const queryClient = useQueryClient();
  const ask = useMutation({
    mutationFn: () => askTrustServerFn({ data: { organizationSlug, code: passkey.code } }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: passkeysQueryOptions(organizationSlug).queryKey }),
  });
  if (passkey.asked || ask.isSuccess) return <p className="text-sm text-muted-foreground">Waiting for an owner or admin.</p>;
  return (
    <div className="flex flex-col gap-1">
      <Button variant="outline" size="sm" className="self-start" disabled={ask.isPending} onClick={() => ask.mutate()}>
        {ask.isPending ? <Spinner data-icon="inline-start" /> : null}
        Ask to be trusted
      </Button>
      {ask.isError ? <p role="alert" className="text-sm text-destructive">{toErrorMessage(ask.error, "Couldn't ask. Try again.")}</p> : null}
    </div>
  );
}

/** For a refusal of an untrusted passkey: the command a trusted device runs, and the ask to an owner or admin. */
export function UntrustedPasskeyNext({ organizationSlug }: { organizationSlug: string }) {
  const { data } = useQuery(passkeysQueryOptions(organizationSlug));
  const passkey = data?.passkeys.find((row) => !trustedEverywhere(row));
  if (passkey === undefined) return null;
  return (
    <div className="flex flex-col gap-2 pt-1">
      <CopyBlock value={`ployz device approve ${passkey.checkCode}`} />
      <AskToBeTrusted organizationSlug={organizationSlug} passkey={passkey} />
    </div>
  );
}
