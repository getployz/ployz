import type { Patch, PatchConflict } from "@ployz/sdk";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { placeOf } from "@ployz/sdk/config";
import { Schema } from "effect";
import { ChevronRightIcon } from "lucide-react";
import { Fragment, useEffect, useState } from "react";
import { toast } from "sonner";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { pieces } from "#/modules/drafts/patch-change";
import { approve } from "#/modules/passkeys/passkey-approval";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { problemOf } from "#/modules/passkeys/passkey-statement";
import { firstCopiesOf, pinSpecs, prepare, signVersions } from "../deploy-plan";
import { secretWarnings, type ServiceSummary, silentServers, summarizeDeploy } from "../deploy-summary";
import { stagedCount } from "../environment-model";
import type { LiveNamespace } from "../live-cluster";
import { handOffDeployServerFn, pinTagsServerFn } from "../live-cluster.functions";
import { lastKnownQuery } from "../live-cluster.queries";
import { useFleet, useLiveCluster, useStaging } from "../live-cluster-provider";
import { stagingQueryOptions } from "../staging.queries";
import { ConfigContents } from "./config-contents";
import { SignedLines, Warning } from "./signed-lines";

/** An Environment as a person names it, `project/environment`, or its Namespace when it is no Project's. */
const placeName = (namespace: string) => {
  const place = placeOf(namespace);
  return place.kind === "environment" ? `${place.project}/${place.environment}` : namespace;
};

const isVarField = Schema.is(Schema.Struct({ var: Schema.Struct({ key: Schema.String }) }));
const isConfigField = Schema.is(Schema.Struct({ config: Schema.Struct({ name: Schema.String }) }));

/** Why a staged change can't deploy, as `ployz diff` words it. */
export function conflictWords(conflict: PatchConflict, unanswered: string): string {
  switch (conflict.kind.conflict) {
    case "moved": {
      const { field } = conflict.kind;
      const named = isVarField(field) ? `variable ${field.var.key}`
        : isConfigField(field) ? `config file ${field.config.name}` : field.replaceAll("_", " ");
      return `Its ${named} changed on the servers since this was staged.`;
    }
    case "mixed": return `Its copies run ${conflict.kind.versions} different specs.`;
    case "gone": return "No server runs it any longer.";
    case "unread": return `can't deploy until ${unanswered} answers: it may already run there or share a domain with a service there.`;
    case "taken": return "A running service already has this name.";
    case "update_only": return "Its update settings deploy only with a change that starts a new copy.";
    case "one_writer": return `Its volume ${conflict.kind.volume} takes one writer, so it runs one replica. Set its replicas to 1.`;
    case "invalid_configs": return `Its config files and mounts don't agree: ${conflict.kind.why}`;
    case "renamed": return `The servers run it under this name, but the change was staged for ${conflict.kind.staged}. Discard it and stage it again.`;
  }
}

/** The bottom bar: what is staged in the inbox, Discard, and the one Deploy that signs it. */
export function DeployBar({ namespace, live }: { namespace: string; live: LiveNamespace | undefined }) {
  const { patch, problem, stage } = useStaging(namespace);
  const [open, setOpen] = useState(false);
  const count = stagedCount(patch);
  if (count === 0) return null;
  const discard = () => stage.mutate([
    ...Object.keys(patch.services ?? {}).map((service_id) => ({ unstage: { service_id } })),
    ...(patch.new ?? []).map((spec) => ({ drop_new: { name: spec.name } })),
  ]);
  return (
    <div className="pointer-events-auto absolute bottom-4 left-4 z-10 flex w-fit max-w-[min(32rem,calc(100%-2rem))] flex-col gap-2 rounded-lg border bg-background px-4 py-2 shadow-md">
      {problem === null ? null : <p role="alert" className="max-h-40 overflow-y-auto text-sm wrap-anywhere text-destructive">{problem}</p>}
      <div className="flex items-center gap-3">
        <span className="text-sm"><span className="font-medium text-changed-deep">Staged</span> {count === 1 ? "1 change" : `${count} changes`}</span>
        <Button variant="outline" size="sm" disabled={stage.isPending} onClick={discard}>Discard</Button>
        <Button variant="intent" size="sm" disabled={live === undefined} onClick={() => setOpen(true)}>Deploy</Button>
      </div>
      {open && live !== undefined ? <DeployDialog namespace={namespace} live={live} onClose={() => setOpen(false)} /> : null}
    </div>
  );
}

function ServiceLine({ service, removed, changes }: Omit<ServiceSummary, "key">) {
  return (
    <li className="wrap-anywhere">
      <span className="font-medium">{service}</span>:{" "}
      <span className={removed ? "text-destructive" : undefined}>
        {changes.map((words, index) => <Fragment key={index}>{index === 0 ? null : ", "}{pieces(words)}</Fragment>)}
      </span>
    </li>
  );
}

/**
 * What a passkey signs for `namespace`, then the hand-off that rolls it out. It signs every staged change, or only
 * `only`, a part of staging such as the new Services that make a template's Volumes.
 */
export function DeployDialog({ namespace, live, only, shipped, onClose }: {
  namespace: string;
  live: LiveNamespace;
  only?: Patch;
  /** Staging's own copy of `only`, which leaves staging once it runs; `only` itself when absent. */
  shipped?: Patch;
  onClose: () => void;
}) {
  const { organizationSlug, sealed } = useLiveCluster();
  const fleet = useFleet();
  const { patch } = useStaging(namespace);
  const queryClient = useQueryClient();
  // What the dialog shows is what it signs and what leaves staging: later edits wait for the next Deploy.
  const [shown] = useState(() => only ?? patch);
  const [prepared] = useState(() => prepare(shown, live, sealed));
  const running = new Set(live.installed.map((spec) => spec.name));
  const firstCopies = prepared.kind === "ready" ? firstCopiesOf(namespace, prepared.specs, running) : {};
  const serverName = (id: string) => fleet?.servers.find((server) => server.id === id)?.name ?? id;
  const tags = prepared.kind === "ready" ? prepared.tags : [];
  const pins = useMutation({
    mutationFn: () => tags.length === 0 ? Promise.resolve([]) : pinTagsServerFn({ data: { organizationSlug, tags: [...tags] } }),
  });
  const { mutate: pin } = pins;
  useEffect(() => {
    if (prepared.kind === "ready") pin();
  }, [prepared.kind, pin]);
  const pinned = prepared.kind === "ready" && pins.data !== undefined ? pinSpecs(prepared.specs, pins.data) : null;
  const silent = live.unanswered.map(({ name }) => name);
  const unanswered = silent.join(", ");
  const lastKnown = useQuery(lastKnownQuery(fleet, silent));
  const affected = lastKnown.data === undefined ? null : silentServers(shown, lastKnown.data);
  const deploy = useMutation({
    mutationFn: async () => {
      if (prepared.kind !== "ready" || pinned === null || !pinned.ok) return;
      const cluster = fleet?.cluster;
      if (cluster === null || cluster === undefined) throw new Error("The server this browser entered by holds no Sealing Key, which a version signs for.");
      const versions = pinned.specs.length === 0 ? [] : await signVersions(
        { cluster, namespace, specs: pinned.specs },
        (bundle) => approve({ purpose: "workflow", answer: (sign) => sign(bundle) }),
      );
      await handOffDeployServerFn({ data: {
        organizationSlug, namespace, key: crypto.randomUUID().replaceAll("-", ""),
        plan: JSON.stringify({ specs: pinned.specs, versions }), removals: [...prepared.removals], firstCopies, shipped: JSON.stringify(shipped ?? shown),
      } });
    },
    onSuccess: () => {
      toast.success("Deploying. It finishes even if you close this tab.");
      void queryClient.invalidateQueries({ queryKey: ["live-namespace", namespace] });
      void queryClient.invalidateQueries({ queryKey: stagingQueryOptions(organizationSlug, namespace).queryKey });
      onClose();
    },
  });

  return (
    <Dialog open onOpenChange={(next) => { if (!next) onClose(); }}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>Deploy {placeName(namespace)}</DialogTitle>
        </DialogHeader>
        <div className="-m-1 flex max-h-[60vh] flex-col gap-4 overflow-y-auto p-1">
          {prepared.kind === "nothing" ? <p className="text-sm text-muted-foreground">Every server that answered already runs this.</p> : null}
          {prepared.kind === "conflicts" ? (
            <div role="alert" className="flex flex-col gap-2">
              <p className="text-sm text-destructive">Nothing can deploy until each of these is resolved.</p>
              <ul className="flex flex-col gap-1 text-sm">
                {prepared.conflicts.map((conflict, index) => (
                  <li key={index}><span className="font-medium">{conflict.service}</span> {conflictWords(conflict, unanswered)}</li>
                ))}
              </ul>
            </div>
          ) : null}
          {prepared.kind === "ready" ? <>
            <ul className="flex flex-col gap-2 text-sm" aria-label="Changes">
              {summarizeDeploy(shown, prepared.lines).map(({ key, ...service }) => <ServiceLine key={key} {...service} />)}
            </ul>
            {secretWarnings(shown, prepared.lines, silent).map((words, index) => <Warning key={index}>{pieces(words)}</Warning>)}
            {affected === null ? null : <p className="text-sm text-warning">{affected}</p>}
            {pins.isError ? <p role="alert" className="text-sm text-destructive">{toErrorMessage(pins.error, "Couldn't read each image's digest.")}</p> : null}
            {pinned !== null && !pinned.ok ? <p role="alert" className="text-sm text-destructive">{pinned.why}</p> : null}
            <Collapsible>
              <CollapsibleTrigger render={<Button variant="ghost" size="sm" className="group self-start" />}>
                <ChevronRightIcon data-icon="inline-start" className="group-data-panel-open:rotate-90" />Details
              </CollapsibleTrigger>
              <CollapsibleContent className="flex flex-col gap-4 pt-2">
                {prepared.specs.length > 0 ? <p className="text-sm text-muted-foreground">Your passkey signs exactly this.</p> : null}
                {!live.complete ? <p className="text-sm text-warning">{unanswered} didn't answer. This review leaves out what runs there.</p> : null}
                <SignedLines lines={prepared.lines} />
                <ConfigContents files={prepared.files} />
                {Object.keys(firstCopies).length > 0 ? (
                  <div className="flex flex-col gap-1">
                    <p className="text-sm font-medium">New volumes</p>
                    <p className="text-sm text-muted-foreground">Each starts on the server its signed birth names. The deploy stops if any server holds a copy already or doesn't answer.</p>
                    <ul className="flex flex-col gap-0.5 text-sm">
                      {Object.entries(firstCopies).map(([volume, server]) => (
                        <li key={volume} className="min-w-0 break-all"><span className="font-mono text-xs">{volume}</span> on <span className="font-medium">{serverName(server)}</span></li>
                      ))}
                    </ul>
                  </div>
                ) : null}
                {pinned?.ok && pinned.specs.length > 0 ? (
                  <div className="flex flex-col gap-1">
                    <p className="text-sm font-medium">Images it runs</p>
                    {pinned.pins.length > 0 ? <p className="text-sm text-muted-foreground">Ployz Cloud read each tag's digest from its registry.</p> : null}
                    <ul className="flex flex-col gap-0.5 text-sm">
                      {pinned.specs.map((spec) => (
                        <li key={spec.name} className="min-w-0 break-all"><span className="font-medium">{spec.name}</span> <span className="font-mono text-xs">{spec.container.image}</span></li>
                      ))}
                    </ul>
                  </div>
                ) : null}
              </CollapsibleContent>
            </Collapsible>
          </> : null}
          {deploy.isError ? <ProblemAlert problem={problemOf(deploy.error, (error) => toErrorMessage(error, "The deploy didn't start."))} organizationSlug={organizationSlug} from="deploy" /> : null}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>Cancel</Button>
          <Button disabled={prepared.kind !== "ready" || pinned === null || !pinned.ok || deploy.isPending || lastKnown.isLoading} onClick={() => deploy.mutate()}>
            {deploy.isPending || (prepared.kind === "ready" && (pins.isPending || lastKnown.isLoading)) ? <Spinner data-icon="inline-start" /> : null}
            Deploy
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
