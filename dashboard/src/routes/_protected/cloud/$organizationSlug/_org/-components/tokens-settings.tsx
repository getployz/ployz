import { useState } from "react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { KeyRoundIcon } from "lucide-react";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { organizationTokensQueryOptions, useRevokeOrganizationToken } from "#/modules/identity/organization-token.queries";
import { calendarDay, useTimeZone } from "#/utils/time-zone";

export function TokensSettings({ organizationSlug }: { organizationSlug: string }) {
  const { data: tokens } = useSuspenseQuery(organizationTokensQueryOptions(organizationSlug));
  const timeZone = useTimeZone();
  const revoke = useRevokeOrganizationToken(organizationSlug);

  return (
    <SettingsSection id="tokens" title="Tokens">
      {tokens.length > 0 ? (
        <SettingsList label="Tokens">
          {tokens.map((token) => (
            <TokenItem key={token.id} token={token} timeZone={timeZone} onRevoke={() => revoke.mutate(token.id)} />
          ))}
        </SettingsList>
      ) : (
        <SettingsEmpty title="No tokens">Each CI key and agent login gets a token here. Make a CI key with ployz key add --ci --env ENV.</SettingsEmpty>
      )}
    </SettingsSection>
  );
}

type TokenOwner = { readonly name: string; readonly email: string; readonly you: boolean };

/** `timeZone` is the viewer's (`useTimeZone`), so the server render and the browser agree on the expiry's day. */
export function TokenItem({ token, timeZone, onRevoke }: {
  token: { name: string; scope: string; expires_at: string; expired: boolean; deploys_unasked: boolean; owner: TokenOwner };
  timeZone: string;
  onRevoke: () => void;
}) {
  const [confirming, setConfirming] = useState(false);
  const owner = token.owner.name || token.owner.email;
  const by = token.owner.you || token.scope === `Full as ${owner}` ? "" : ` · by ${owner}`;
  return (
    <SettingsListItem
      media={<KeyRoundIcon />}
      label={token.name}
      hint={`${token.scope}${by}${token.deploys_unasked ? " · Deploys without approval" : ""} · ${token.expired ? "Expired" : "Expires"} ${calendarDay(timeZone).format(new Date(token.expires_at))}`}
      commit="confirm"
      actions={(
        <>
          <Button variant="ghost" size="sm" onClick={() => setConfirming(true)}>
            Revoke
          </Button>
          <ConfirmDialog
            open={confirming}
            onOpenChange={setConfirming}
            title={`Revoke ${token.name}?`}
            description="Anything using it stops working."
            actionLabel="Revoke"
            variant="destructive"
            onConfirm={() => {
              setConfirming(false);
              onRevoke();
            }}
          />
        </>
      )}
    />
  );
}
