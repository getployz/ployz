import { useState } from "react";
import type { RuleView, Signed } from "@ployz/sdk";
import type { RegistrySource } from "@ployz/sdk/authority";
import { TriangleAlertIcon } from "lucide-react";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { SettingsEmpty } from "#/components/settings/settings-list";
import { Button } from "#/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Spinner } from "#/components/ui/spinner";
import { Switch } from "#/components/ui/switch";
import { diffQuery, ruleQuery, useStoreView } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { useSaveTap } from "#/modules/deploy-approval/save-sheet";
import { priorOf, sourceName } from "#/modules/deploy-approval/source-step";
import { answerRule, draftEnd, keptRule, RuleRefused, ruleOn } from "./auto-deploy-rule";

type Place = { organizationSlug: string; projectSlug: string; environmentSlug: string };

const listed = (names: readonly string[]) =>
  names.length <= 1 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;

/** A registry repository Services run images from, with those Services. */
type Repository = { readonly registry: RegistrySource; readonly name: string; readonly services: string[] };

/** Each registry repository a Saved Service runs an image from, once, as the Store names it. */
function imageRepositories(view: RuleView): Repository[] {
  const found = new Map<string, Repository>();
  for (const image of view.images ?? []) {
    if (image.registry === undefined) continue;
    const name = `${image.registry.host}/${image.registry.repository}`;
    const repository = found.get(name) ?? { registry: image.registry, name, services: [] };
    repository.services.push(image.service);
    found.set(name, repository);
  }
  return [...found.values()];
}

/**
 * The rule the person's passkey signed for this Environment: pushes to one branch, which a Deploy approves and each
 * Service's Auto-deploy triggers, or every image pushed to one registry repository. Approve again signs its next
 * generation, and Revoke ends it: a revoked rule builds nothing until a tap signs it again.
 */
export function StoreAutomaticDeploys({ organizationSlug, projectSlug, environmentSlug }: Place) {
  const environment = { project: projectSlug, environment: environmentSlug };
  const read = useStoreView(organizationSlug, ruleQuery(environment));
  const diff = useStoreView(organizationSlug, diffQuery(environment));
  const saveTap = useSaveTap(organizationSlug);
  const writer = useStoreWriter(organizationSlug);
  const [ending, setEnding] = useState(false);
  if (!read.ok) return null;
  const view = read.value;
  const kept = keptRule(view);
  const keptBranch = kept !== null && "branch" in kept.source ? kept.source : null;
  const keptImages = kept !== null && !("branch" in kept.source) ? kept.source : null;
  const on = ruleOn(view);
  const imagesOn = on && keptImages !== null;
  const repositories = imageRepositories(view);
  // Signing the rule saves what is staged, so it waits for a read that shows nothing is, and names that review: the
  // Store refuses the Save if anyone stages since.
  const clean = diff.ok && diff.value.holds_staged ? diff.value.version : null;
  const staged = diff.ok && !diff.value.holds_staged;
  const held = on ? view.changed : [];
  const approve = (source: { repository_id: number; branch: string } | { registry: RegistrySource }) => {
    if (clean === null) return;
    // Whatever stopped it already showed; the row stays as the Store keeps the rule.
    saveTap.save({ command: "publish", environment, version: clean, accept_volume_loss: [], message: null }, [], { ...source, shown: priorOf(view) })
      .catch(() => undefined);
  };
  const deploysImages = (repository: Repository) => imagesOn && keptImages !== null
    && keptImages.host === repository.registry.host && keptImages.repository === repository.registry.repository;
  return (
    <SettingsSection id="automatic-deploys" title="Automatic deploys"
      description="Deploy each push or new image without a prompt.">
      {imagesOn && keptImages !== null ? (
        <SettingsRow
          label={held.length > 0
            ? <span className="flex items-center gap-2"><TriangleAlertIcon className="size-4 shrink-0 text-warning" />New images from {sourceName(keptImages)} are on hold</span>
            : "Approval"}
          hint={held.length > 0 ? `${listed(held)} changed since you approved.`
            : staged ? "Save or discard your changes first."
            : "Approve again after you add a server or a deploy is refused."}
          commit="none"
          control={(
            <Button variant={held.length > 0 ? "default" : "outline"} disabled={clean === null} onClick={() => approve({ registry: keptImages })}>
              Approve again
            </Button>
          )}
        />
      ) : null}
      {repositories.map((repository) => (
        <SettingsRow
          key={repository.name}
          label={<>Deploy every image pushed to <span className="font-mono">{repository.name}</span></>}
          hint={deploysImages(repository)
            ? `Deploying a new digest of ${listed(repository.services)} needs no prompt.`
            : staged ? "Save or discard your changes first."
            : `Approve once. Then deploying a new digest of ${listed(repository.services)} needs no prompt.`}
          commit="none"
          control={
            <Switch aria-label={`Deploy every image pushed to ${repository.name}`} checked={deploysImages(repository)}
              disabled={!deploysImages(repository) && clean === null}
              onCheckedChange={(next) => {
                if (!next) setEnding(true);
                else approve({ registry: repository.registry });
              }} />
          }
        />
      ))}
      {keptBranch !== null ? (
        <SettingsRow
          label={!on ? "Revoked"
            : held.length > 0
              ? <span className="flex items-center gap-2"><TriangleAlertIcon className="size-4 shrink-0 text-warning" />Pushes to {keptBranch.branch} are on hold</span>
              : `Pushes to ${keptBranch.branch}`}
          hint={held.length > 0 ? `${listed(held)} changed since you approved.`
            : staged ? "Save or discard your changes first."
            : on ? `Approved for ${listed(kept?.services.map((service) => service.name) ?? [])}.`
            : `Your next deploy asks to approve pushes to ${keptBranch.branch}.`}
          commit="none"
          control={(
            <div className="flex gap-2">
              {on ? <Button variant="outline" onClick={() => setEnding(true)}>Revoke</Button> : null}
              <Button variant={held.length > 0 ? "default" : "outline"} disabled={clean === null}
                onClick={() => approve({ repository_id: keptBranch.repository_id, branch: keptBranch.branch })}>
                Approve again
              </Button>
            </div>
          )}
        />
      ) : null}
      {kept === null && repositories.length === 0 ? (
        view.sources.length === 0
          ? <SettingsEmpty title="No service builds from GitHub">Connect a service to a repository first.</SettingsEmpty>
          : <SettingsEmpty title="Not approved yet">Your next deploy asks to approve pushes.</SettingsEmpty>
      ) : null}
      {ending ? (
        <RevokeDialog view={view} stops={keptImages !== null ? `New images from ${sourceName(keptImages)} stop deploying.` : `Pushes to ${keptBranch?.branch ?? "your branch"} stop deploying.`} onClose={() => setEnding(false)}
          commit={async (rule) => { await writer.commit({ command: "approve_rule", environment, rule }); }} />
      ) : null}
      {saveTap.sheet}
    </SettingsSection>
  );
}

/** What revoking the rule asks: one passkey prompt for its ending generation, which `commit` keeps in the Store. */
function RevokeDialog({ view, stops, onClose, commit }: {
  view: RuleView;
  stops: string;
  onClose: () => void;
  commit: (rule: Signed) => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);

  const end = async () => {
    if (busy) return;
    setBusy(true);
    setFailed(null);
    try {
      await commit(await answerRule(await draftEnd(view)));
      onClose();
    } catch (error) {
      // The Store's refusal toasts by itself; a passkey's or the draft's shows here.
      if (error instanceof RuleRefused) setFailed(error.message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open onOpenChange={(next) => { if (!next && !busy) onClose(); }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Revoke automatic deploys?</DialogTitle>
          <DialogDescription>{stops}</DialogDescription>
        </DialogHeader>
        {failed !== null ? <p role="alert" className="text-sm text-destructive">{failed}</p> : null}
        <DialogFooter>
          <DialogClose render={<Button variant="outline" disabled={busy} />}>Cancel</DialogClose>
          <Button disabled={busy} onClick={() => void end()}>
            {busy ? <Spinner data-icon="inline-start" /> : null}
            Revoke
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
