import { placeOf } from "@ployz/sdk/config";
import { Link } from "@tanstack/react-router";
import { getDashboardDestination } from "#/components/shell/dashboard-navigation-model";
import { buttonVariants } from "#/components/ui/button-variants";
import { PatchChange } from "#/modules/drafts/patch-change";
import { summarizePatch } from "#/modules/drafts/patch-summary";
import type { StagedSources } from "#/modules/drafts/staged-source";

/** Where an Environment's staged changes are reviewed and deployed: its canvas. */
export function ReviewLink({ organizationSlug, namespace }: { organizationSlug: string; namespace: string }) {
  const place = placeOf(namespace);
  if (place.kind !== "environment") return null;
  return (
    <Link className={buttonVariants({ variant: "outline" })}
      {...getDashboardDestination({ kind: "environment", organizationSlug, projectSlug: place.project, environmentSlug: place.environment }, "architecture")}>
      Review
    </Link>
  );
}

/** What a Patch changes, by Service. */
export const Changes = ({ patch, sources }: { patch: Parameters<typeof summarizePatch>[0]; sources?: StagedSources }) => {
  const services = summarizePatch(patch, sources);
  if (services.length === 0) return <span>No changes</span>;
  return <>{services.map(({ key, service, id, changes }) => (
    <span key={key} className="block">
      <span className="font-mono">{service}</span>{id === null ? null : <span className="font-mono text-muted-foreground"> {id.slice(0, 8)}</span>}
      {changes.map((change) => <PatchChange key={change.field} change={change} />)}
    </span>
  ))}</>;
};
