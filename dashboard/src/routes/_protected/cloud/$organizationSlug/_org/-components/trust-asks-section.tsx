import { useQuery } from "@tanstack/react-query";
import { KeyRoundIcon } from "lucide-react";
import { RelativeTime } from "#/components/relative-time";
import { SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { CopyBlock } from "#/modules/machines/add-server/copy-block";
import { useMemberGate } from "#/modules/organization/members.queries";
import { type TrustAsk, trustAsksQueryOptions } from "#/modules/passkeys/passkeys.queries";

/** Members' passkeys waiting for an owner or admin to trust them; nothing until one asks. */
export function TrustAsksSection({ organizationSlug }: { organizationSlug: string }) {
  const gate = useMemberGate(organizationSlug, "servers:shell");
  const { data } = useQuery({ ...trustAsksQueryOptions(organizationSlug), enabled: gate.allowed });
  if (!gate.allowed || data === undefined || data.asks.length === 0) return null;
  return (
    <SettingsSection id="trust-asks" title="Waiting for trust">
      <SettingsList label="Waiting for trust">
        {data.asks.map((ask) => <TrustAskRow key={`${ask.userId}:${ask.code}`} ask={ask} />)}
      </SettingsList>
    </SettingsSection>
  );
}

function TrustAskRow({ ask }: { ask: TrustAsk }) {
  return (
    <SettingsListItem
      media={<KeyRoundIcon />}
      label={ask.name}
      hint={<><span className="font-mono">{ask.checkCode}</span> · Asked <RelativeTime date={new Date(ask.askedAt)} /></>}
      commit="none"
    >
      <div className="pt-2">
        <CopyBlock value={`ployz device approve ${ask.checkCode}`} />
      </div>
    </SettingsListItem>
  );
}
