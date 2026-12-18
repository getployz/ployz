import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { RelativeTime } from "#/components/relative-time";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { CopyBlock } from "#/modules/machines/add-server/copy-block";
import { askTrustServerFn } from "./passkeys.functions";
import { passkeysQueryOptions, type PasskeyRow, type PasskeysView, trustAsksQueryOptions, trustedEverywhere } from "./passkeys.queries";

export function AskToBeTrusted({ organizationSlug, passkey }: { organizationSlug: string; passkey: Pick<PasskeyRow, "code" | "asked"> }) {
  const queryClient = useQueryClient();
  const ask = useMutation({
    mutationFn: () => askTrustServerFn({ data: { organizationSlug, code: passkey.code } }),
    onSuccess: () => Promise.all([
      queryClient.invalidateQueries({ queryKey: passkeysQueryOptions(organizationSlug).queryKey }),
      queryClient.invalidateQueries({ queryKey: trustAsksQueryOptions(organizationSlug).queryKey }),
    ]),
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

export function PasskeyTrustSteps({ organizationSlug, passkey, from, canAsk }: {
  organizationSlug: string;
  passkey: Pick<PasskeyRow, "code" | "checkCode" | "installLine" | "asked">;
  from: PasskeysView["approveFrom"];
  canAsk: boolean;
}) {
  return (
    <div className="flex flex-col gap-2 pt-2">
      {from === null
        ? (
          <>
            <p className="text-sm text-muted-foreground">Add it on each server:</p>
            <CopyBlock value={`sudo ployz key add ${passkey.installLine}`} />
            <p className="text-sm text-muted-foreground">Approve it from a device your servers trust:</p>
            <CopyBlock value={`ployz device approve ${passkey.checkCode}`} />
          </>
        )
        : (
          <>
            <p className="text-sm text-muted-foreground">
              Approve it from device <span className="font-mono">{from.device}</span>, active <RelativeTime date={new Date(from.lastActiveAt)} />:
            </p>
            <CopyBlock value={`ployz device approve ${passkey.checkCode}`} />
            <Collapsible className="flex flex-col gap-2">
              <CollapsibleTrigger render={<Button variant="link" size="sm" className="self-start" />}>
                Don't have that device? Add it on each server instead
              </CollapsibleTrigger>
              <CollapsibleContent>
                <CopyBlock value={`sudo ployz key add ${passkey.installLine}`} />
              </CollapsibleContent>
            </Collapsible>
          </>
        )}
      {canAsk ? <AskToBeTrusted organizationSlug={organizationSlug} passkey={passkey} /> : null}
    </div>
  );
}

export function UntrustedPasskeyNext({ organizationSlug, code }: { organizationSlug: string; code?: string | undefined }) {
  const { data } = useQuery(passkeysQueryOptions(organizationSlug));
  const passkey = data?.passkeys.find((row) => code === undefined ? !trustedEverywhere(row) : row.code === code);
  if (data === undefined || passkey === undefined) return null;
  return <PasskeyTrustSteps organizationSlug={organizationSlug} passkey={passkey} from={data.approveFrom} canAsk={data.canAsk} />;
}
