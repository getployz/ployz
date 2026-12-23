import { Suspense } from "react";
import { useMutation, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { ArchiveIcon, FilePenIcon, InboxIcon } from "lucide-react";
import { toast } from "sonner";
import { prefetchRemote } from "#/collections/route-data";
import { CopyButton } from "#/components/copy-button";
import { DashboardPage } from "#/components/dashboard-page";
import { RelativeTime } from "#/components/relative-time";
import { RouteErrorAlert } from "#/components/route-error-alert";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { buttonVariants } from "#/components/ui/button-variants";
import { placeOf } from "@ployz/sdk/config";
import { Link } from "@tanstack/react-router";
import { getDashboardDestination } from "#/components/shell/dashboard-navigation-model";
import { Skeleton } from "#/components/ui/skeleton";
import type { DraftAuthor } from "#/modules/drafts/tables";
import { dropDraftProposalServerFn, importDraftsServerFn, takeDraftProposalServerFn } from "#/modules/drafts/drafts.functions";
import { draftsInbox, draftsInboxKey } from "#/modules/drafts/drafts.queries";
import { summarizePatch } from "#/modules/drafts/patch-summary";
import type { StagedSources } from "#/modules/drafts/staged-source";
import { useRoleGate } from "#/modules/organization/members.queries";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/drafts")({
  staticData: { section: "drafts" },
  loader: ({ params, context }) => prefetchRemote(context, draftsInbox(params.organizationSlug)),
  errorComponent: () => (
    <DashboardPage width="content" title="Drafts">
      <RouteErrorAlert title="Drafts couldn’t load" description="Try loading the page again." />
    </DashboardPage>
  ),
  component: RouteComponent,
});

function RouteComponent() {
  return (
    <DashboardPage width="content" title="Drafts">
      <Suspense fallback={<Skeleton className="h-48 w-full" />}><Inbox /></Suspense>
    </DashboardPage>
  );
}

const AUTHOR = { person: "A person", agent: "An agent", link: "A link", import: "An earlier draft" } satisfies Record<DraftAuthor["kind"], string>;

/** Where an Environment's staged changes are reviewed and deployed: its canvas. */
function ReviewLink({ organizationSlug, namespace }: { organizationSlug: string; namespace: string }) {
  const place = placeOf(namespace);
  if (place.kind !== "environment") return null;
  return (
    <Link className={buttonVariants({ variant: "outline" })}
      {...getDashboardDestination({ kind: "environment", organizationSlug, projectSlug: place.project, environmentSlug: place.environment }, "architecture")}>
      Review
    </Link>
  );
}

const Changes = ({ patch, sources }: { patch: Parameters<typeof summarizePatch>[0]; sources?: StagedSources }) => {
  const services = summarizePatch(patch, sources);
  if (services.length === 0) return <span>No changes</span>;
  return <>{services.map(({ key, service, id, changes }) => (
    <span key={key} className="block">
      <span className="font-mono">{service}</span>{id === null ? null : <span className="font-mono text-muted-foreground"> {id.slice(0, 8)}</span>}
      {changes.map(({ field, from, to }) => <span key={field} className="block">{field}: <span className="font-mono whitespace-pre-wrap">{from}</span> to <span className="font-mono whitespace-pre-wrap">{to}</span></span>)}
    </span>
  ))}</>;
};

function Inbox() {
  const { organizationSlug } = Route.useParams();
  const queryClient = useQueryClient();
  const { data } = useSuspenseQuery(draftsInbox(organizationSlug));
  const stage = useRoleGate(organizationSlug, "changes:stage");
  const settled = () => queryClient.invalidateQueries({ queryKey: draftsInboxKey(organizationSlug) });
  const take = useMutation({
    mutationFn: (id: string) => takeDraftProposalServerFn({ data: { organizationSlug, id } }),
    onSuccess: async () => {
      toast.success("Staged. Deploy it from ployz or the Environment.");
      await settled();
    },
    onError: (error) => toast.error(error.message),
  });
  const drop = useMutation({
    mutationFn: (id: string) => dropDraftProposalServerFn({ data: { organizationSlug, id } }),
    onSuccess: settled,
    onError: (error) => toast.error(error.message),
  });
  const bringBack = useMutation({
    mutationFn: (namespace: string) => importDraftsServerFn({ data: { organizationSlug, namespace } }),
    onSuccess: settled,
    onError: (error) => toast.error(error.message),
  });
  return (
    <div className="flex flex-col gap-8">
      <SettingsSection id="staged" title="Staged" description="Changes staged for each Environment, the same ones ployz diff shows. Nothing here is deployed.">
        {data.staged.length === 0 ? <SettingsEmpty title="Nothing staged" /> : (
          <SettingsList label="Staged Environments">
            {data.staged.map((staging) => (
              <SettingsListItem
                key={staging.namespace}
                media={<FilePenIcon />}
                commit="none"
                label={<span className="font-mono">{staging.namespace}</span>}
                hint={<><Changes patch={staging.patch} sources={staging.sources} />{staging.updatedAt === null ? null : <span className="block">Saved <RelativeTime date={new Date(staging.updatedAt)} /></span>}</>}
                actions={<ReviewLink organizationSlug={organizationSlug} namespace={staging.namespace} />}
              />
            ))}
          </SettingsList>
        )}
      </SettingsSection>
      <SettingsSection id="proposals" title="Proposals" description="Changes an agent, a link or an earlier draft offers. Stage one to review and deploy it.">
        {data.proposals.length === 0 ? <SettingsEmpty title="No proposals" /> : (
          <SettingsList label="Proposals">
            {data.proposals.map((proposal) => (
              <SettingsListItem
                key={proposal.id}
                media={<InboxIcon />}
                commit="none"
                label={proposal.title ?? "Proposal"}
                hint={(
                  <>
                    <span className="block">
                      <span className="font-mono">{proposal.namespace}</span> · {AUTHOR[proposal.author.kind]} · <RelativeTime date={new Date(proposal.createdAt)} />
                    </span>
                    <Changes patch={proposal.patch} />
                    {proposal.skipped.map((skip) => (
                      <span key={`${skip.service}:${skip.setting}`} className="block text-muted-foreground">
                        Not carried: {skip.service === null ? null : <span className="font-mono">{skip.service} </span>}{skip.setting}, {skip.why}
                      </span>
                    ))}
                  </>
                )}
                actions={(
                  <>
                    {proposal.link === null ? null : <CopyButton value={proposal.link} label="Copy link" />}
                    <Button variant="ghost" disabled={!stage.allowed || drop.isPending} onClick={() => drop.mutate(proposal.id)}>Drop</Button>
                    <Button variant="outline" disabled={!stage.allowed || take.isPending} onClick={() => take.mutate(proposal.id)}>Stage</Button>
                  </>
                )}
              />
            ))}
          </SettingsList>
        )}
      </SettingsSection>
      {data.importable.length === 0 ? null : (
        <SettingsSection id="earlier" title="Earlier drafts" description="Changes staged in the dashboard before 0.5. Cloud reads what your servers run and offers each Environment's as one proposal.">
          <SettingsList label="Earlier drafts">
            {data.importable.map((namespace) => (
              <SettingsListItem
                key={namespace}
                media={<ArchiveIcon />}
                commit="none"
                label={<span className="font-mono">{namespace}</span>}
                actions={<Button variant="outline" disabled={!stage.allowed || bringBack.isPending} onClick={() => bringBack.mutate(namespace)}>Bring back</Button>}
              />
            ))}
          </SettingsList>
        </SettingsSection>
      )}
    </div>
  );
}
