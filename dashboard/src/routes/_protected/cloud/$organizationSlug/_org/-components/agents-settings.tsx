import { Suspense } from "react";
import { useMutation, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { CopyButton } from "#/components/copy-button";
import { SettingsEmpty } from "#/components/settings/settings-list";
import { SettingsDanger, SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { forgetVisitorKeyServerFn, makeVisitorKeyServerFn } from "#/modules/drafts/drafts.functions";
import { visitorKey, visitorKeyKey } from "#/modules/drafts/drafts.queries";
import { useRoleGate } from "#/modules/organization/members.queries";

/** Remote MCP's visitor key: Cloud makes it, a person trusts it on their Servers, and it only ever reads. */
export function AgentsSettings({ organizationSlug }: { organizationSlug: string }) {
  return (
    <Suspense fallback={<Skeleton className="h-32 w-full" />}>
      <VisitorKeySection organizationSlug={organizationSlug} />
    </Suspense>
  );
}

function VisitorKeySection({ organizationSlug }: { organizationSlug: string }) {
  const queryClient = useQueryClient();
  const { data: key } = useSuspenseQuery(visitorKey(organizationSlug));
  const gate = useRoleGate(organizationSlug, "agents:manage");
  const settled = () => queryClient.invalidateQueries({ queryKey: visitorKeyKey(organizationSlug) });
  const make = useMutation({
    mutationFn: () => makeVisitorKeyServerFn({ data: { organizationSlug } }),
    onSuccess: settled,
    onError: () => toast.error("Couldn't make a visitor key. Try again."),
  });
  const forget = useMutation({
    mutationFn: () => forgetVisitorKeyServerFn({ data: { organizationSlug } }),
    onSuccess: settled,
    onError: () => toast.error("Couldn't forget the visitor key. Try again."),
  });
  return (
    <SettingsSection
      id="visitor-key"
      title="Remote MCP"
      description="Agents connected to Ployz Cloud read your servers with a visitor key. It reads and changes nothing; agents propose drafts for a person to sign."
    >
      {key === null ? (
        <SettingsEmpty
          title="No visitor key"
          actions={<Button disabled={!gate.allowed || make.isPending} onClick={() => make.mutate()}>Make visitor key</Button>}
        >
          Without one, agents read logs history, metrics and drafts, but not your servers.
        </SettingsEmpty>
      ) : (
        <>
          <SettingsRow
            label="Trust it on your servers"
            hint="Run this from a computer whose device your servers approved. It lasts 30 days; run it again to renew."
            commit="none"
            control={<CopyButton value={key.trustCommand} label="Copy command" />}
          >
            <code className="font-mono text-xs break-all">{key.trustCommand}</code>
          </SettingsRow>
          <SettingsRow
            label="New key"
            hint="Cloud forgets this key and makes another. Trust the new one on your servers."
            commit="none"
            control={<Button variant="outline" disabled={!gate.allowed || make.isPending} onClick={() => make.mutate()}>Make new key</Button>}
          />
          <SettingsDanger
            label="Forget visitor key"
            hint={`Agents stop reading your servers. Remove its trust too with ployz key rm ${key.publicKey}.`}
            action={<Button variant="destructive" disabled={!gate.allowed || forget.isPending} onClick={() => forget.mutate()}>Forget key</Button>}
          />
        </>
      )}
    </SettingsSection>
  );
}
