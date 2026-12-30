import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import type { BucketPlace } from "@ployz/sdk";
import { toast } from "sonner";
import { Button } from "#/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { useFleet } from "#/modules/live-cluster/live-cluster-provider";
import { liveVolumesQuery } from "#/modules/live-cluster/live-cluster.queries";
import { useMemberGate } from "#/modules/organization/members.queries";
import { useProblemToast } from "#/modules/passkeys/passkey-problem";
import { problemOf } from "#/modules/passkeys/passkey-statement";
import { bucketLabel } from "./backup-view";
import { placeKey } from "./backups";
import { backupTermsQuery, useChangeBackups } from "./backups.queries";

export function VolumeBackup({ organizationSlug, docker }: { organizationSlug: string; docker: string }) {
  const terms = useQuery(backupTermsQuery(organizationSlug));
  const live = useQuery(liveVolumesQuery(useFleet()));
  const operate = useMemberGate(organizationSlug, "servers:operate").allowed;
  const change = useChangeBackups(organizationSlug);
  const failed = useProblemToast(organizationSlug, "server");
  if (terms.data === undefined || live.data === undefined) {
    return <span className="text-muted-foreground">{terms.isError || live.isError ? "Couldn't read" : "Loading…"}</span>;
  }
  const mounted = live.data.volumes.find((volume) => volume.docker === docker);
  const { buckets, backedUp } = terms.data;
  const chosen = backedUp.find(({ of }) => mounted === undefined ? `${of.namespace}_${of.name}` === docker : of.volume === mounted.origin);
  const at = chosen?.bucket;
  const named = mounted === undefined ? chosen?.of : { volume: mounted.origin, namespace: mounted.namespace, name: mounted.name };

  function choose(bucket?: BucketPlace) {
    if (named === undefined) return;
    const volumes = [named];
    change.mutate({ volumes: bucket === undefined ? { volumes } : { volumes, bucket } }, {
      onSuccess: () => toast(bucket === undefined ? "Backup removed" : "Backup added"),
      onError: (error) => failed(problemOf(error, (other) => toErrorMessage(other, "Couldn't change the backup."))),
    });
  }

  function action() {
    if (!operate) return null;
    const spinner = change.isPending ? <Spinner data-icon="inline-start" /> : null;
    if (at !== undefined) return <Button variant="outline" size="xs" disabled={change.isPending} onClick={() => choose()}>{spinner}Remove</Button>;
    if (mounted === undefined || !mounted.backable) return null;
    const [only, ...more] = buckets;
    if (only === undefined) {
      return <Button variant="outline" size="xs" nativeButton={false}
        render={<Link to="/cloud/$organizationSlug/~/settings" params={{ organizationSlug }} search={{ section: "backups" }} />}>Add bucket</Button>;
    }
    if (more.length === 0) return <Button variant="outline" size="xs" disabled={change.isPending} onClick={() => choose(only)}>{spinner}Add backup</Button>;
    return <DropdownMenu>
      <DropdownMenuTrigger render={<Button variant="outline" size="xs" disabled={change.isPending} />}>{spinner}Add backup</DropdownMenuTrigger>
      <DropdownMenuContent align="start">
        {buckets.map((place) => <DropdownMenuItem key={placeKey(place)} onClick={() => choose(place)}>{bucketLabel(place, buckets)}</DropdownMenuItem>)}
      </DropdownMenuContent>
    </DropdownMenu>;
  }

  return <div className="flex flex-wrap items-center gap-2">
    <span>{at === undefined ? "None" : bucketLabel(at, buckets)}</span>
    {action()}
  </div>;
}
