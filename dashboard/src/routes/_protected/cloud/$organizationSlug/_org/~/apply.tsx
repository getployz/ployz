import { useEffect, useState } from "react";
import type { Patch } from "@ployz/sdk";
import { useMutation } from "@tanstack/react-query";
import { FilePenIcon } from "lucide-react";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { DashboardPage } from "#/components/dashboard-page";
import { RouteErrorAlert } from "#/components/route-error-alert";
import { SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { toErrorMessage } from "#/lib/error-message";
import { saveLinkedPatchServerFn } from "#/modules/drafts/drafts.functions";
import { PatchChange } from "#/modules/drafts/patch-change";
import type { summarizePatch } from "#/modules/drafts/patch-summary";

/**
 * A link's Patch, read from the fragment in this browser only: a fragment never reaches a server, so no log keeps it.
 * Opening it changes nothing; saving it makes a proposal a person stages from Drafts and signs to deploy.
 */
export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/apply")({
  staticData: { section: "drafts" },
  component: RouteComponent,
});

type Read = { readonly kind: "reading" } | { readonly kind: "read"; readonly patch: Patch; readonly changes: ReturnType<typeof summarizePatch> } | { readonly kind: "damaged"; readonly message: string };

function RouteComponent() {
  const { organizationSlug } = Route.useParams();
  const navigate = useNavigate();
  const [read, setRead] = useState<Read>({ kind: "reading" });
  useEffect(() => {
    const fragment = window.location.hash.slice(1);
    if (fragment === "") return setRead({ kind: "damaged", message: "This link carries no changes." });
    void (async () => {
      try {
        const [{ patchFromFragment }, { summarizePatch }] = await Promise.all([import("@ployz/sdk/config"), import("#/modules/drafts/patch-summary")]);
        const patch = patchFromFragment(fragment);
        setRead({ kind: "read", patch, changes: summarizePatch(patch) });
      } catch (error) {
        setRead({ kind: "damaged", message: toErrorMessage(error, "This link is damaged.") });
      }
    })();
  }, []);
  const save = useMutation({
    mutationFn: (patch: Patch) => saveLinkedPatchServerFn({ data: { organizationSlug, namespace: patch.namespace, patch: JSON.stringify(patch) } }),
    onSuccess: () => navigate({ to: "/cloud/$organizationSlug/~/drafts", params: { organizationSlug } }),
  });
  if (read.kind === "damaged") {
    return (
      <DashboardPage width="content" title="Proposed changes">
        <RouteErrorAlert title="This link can’t be read" description={read.message} />
      </DashboardPage>
    );
  }
  return (
    <DashboardPage width="content" title="Proposed changes">
      {save.error === null ? null : <RouteErrorAlert title="Couldn’t save these changes" description={save.error.message} />}
      {read.kind === "reading" ? null : (
        <SettingsSection
          id="link"
          title={read.patch.namespace}
          description="Someone sent you these changes. Nothing is staged or deployed until you save them, stage them from Drafts and sign the deploy."
          action={<Button disabled={save.isPending} onClick={() => save.mutate(read.patch)}>Save to Drafts</Button>}
        >
          <SettingsList label="Changes">
            {read.changes.map(({ key, service, id, changes }) => (
              <SettingsListItem
                key={key}
                media={<FilePenIcon />}
                commit="none"
                label={<span className="font-mono">{service}{id === null ? "" : ` ${id.slice(0, 8)}`}</span>}
                hint={changes.map((change) => <PatchChange key={change.field} change={change} />)}
              />
            ))}
          </SettingsList>
        </SettingsSection>
      )}
    </DashboardPage>
  );
}
