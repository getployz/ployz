import { useQuery } from "@tanstack/react-query";
import { UserIcon } from "lucide-react";
import { useState } from "react";
import { SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { type KeyRemoval, keyRemovalsQueryOptions } from "#/modules/key-removal/key-removal.queries";
import { useSignKeyRemoval } from "#/modules/key-removal/use-sign-key-removal";
import { useMemberGate } from "#/modules/organization/members.queries";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { problemOf } from "#/modules/passkeys/passkey-statement";
import type { Problem } from "#/modules/passkeys/passkey-trouble";

const status = (removal: KeyRemoval) => {
  if (!removal.signed) return "Still trusted on your servers";
  const [refused] = removal.refused;
  if (refused !== undefined) return `${refused.server} refused: ${refused.reason}`;
  return `Waiting on ${removal.waiting.join(", ")}`;
};

export function KeyRemovalsSection({ organizationSlug }: { organizationSlug: string }) {
  const gate = useMemberGate(organizationSlug, "servers:shell");
  const { data } = useQuery({ ...keyRemovalsQueryOptions(organizationSlug), enabled: gate.allowed });
  if (!gate.allowed || data === undefined || data.removals.length === 0) return null;
  return (
    <SettingsSection id="key-removals" title="Removing from servers">
      <SettingsList label="Removing from servers">
        {data.removals.map((removal) => (
          <KeyRemovalRow key={removal.userId} organizationSlug={organizationSlug} removal={removal} cluster={data.cluster} />
        ))}
      </SettingsList>
    </SettingsSection>
  );
}

function KeyRemovalRow({ organizationSlug, removal, cluster }: { organizationSlug: string; removal: KeyRemoval; cluster: string | null }) {
  const sign = useSignKeyRemoval(organizationSlug);
  const [pending, setPending] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const signable = cluster !== null && removal.keys.length > 0 && (!removal.signed || removal.refused.length > 0);

  async function authenticate() {
    if (cluster === null) return;
    setProblem(null);
    setPending(true);
    try {
      await sign(removal, cluster);
    } catch (error) {
      setProblem(problemOf(error, (failed) => toErrorMessage(failed, "Couldn't remove their keys. Try again.")));
    } finally {
      setPending(false);
    }
  }

  return (
    <SettingsListItem
      media={<UserIcon />}
      label={removal.name}
      hint={`${removal.email} · ${status(removal)}`}
      commit="none"
      actions={signable ? (
        <Button variant="outline" size="sm" disabled={pending} onClick={() => void authenticate()}>
          {pending ? <Spinner data-icon="inline-start" /> : null}
          Authenticate
        </Button>
      ) : null}
    >
      {problem === null ? null : <ProblemAlert problem={problem} organizationSlug={organizationSlug} from="device" />}
    </SettingsListItem>
  );
}
