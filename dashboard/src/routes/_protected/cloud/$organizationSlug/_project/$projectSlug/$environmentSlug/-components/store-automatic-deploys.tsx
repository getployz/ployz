import { useState } from "react";
import type { AutoDeployRule, RuleView, Signed } from "@ployz/sdk";
import { TriangleAlertIcon } from "lucide-react";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { SettingsEmpty } from "#/components/settings/settings-list";
import { Button } from "#/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Spinner } from "#/components/ui/spinner";
import { ruleQuery, useStoreView, useUnstagedVersion } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { useSaveTap } from "#/modules/deploy-approval/save-sheet";
import { keptRules, sourceName } from "#/modules/deploy-approval/source-step";
import { answerRule, draftEnd, RuleRefused } from "./auto-deploy-rule";

type Place = { organizationSlug: string; projectSlug: string; environmentSlug: string };

const listed = (names: readonly string[]) =>
  names.length <= 1 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;

const deploys = (rule: AutoDeployRule) => "branch" in rule.source
  ? <>Pushes to <span className="font-mono">{rule.source.branch}</span></>
  : <>Images pushed to <span className="font-mono">{sourceName(rule.source)}</span></>;

export function StoreAutomaticDeploys({ organizationSlug, projectSlug, environmentSlug }: Place) {
  const environment = { project: projectSlug, environment: environmentSlug };
  const read = useStoreView(organizationSlug, ruleQuery(environment));
  const unstaged = useUnstagedVersion(organizationSlug, environment);
  const saveTap = useSaveTap(organizationSlug);
  const writer = useStoreWriter(organizationSlug);
  const [ending, setEnding] = useState<AutoDeployRule | null>(null);
  if (!read.ok) return null;
  const view = read.value;
  const rules = keptRules(view).filter((rule) => rule.preview === undefined);
  const { version: clean, staged } = unstaged;
  const approve = (rule: AutoDeployRule) => {
    if (clean === null) return;
    const source = "branch" in rule.source
      ? { repository_id: rule.source.repository_id, branch: rule.source.branch }
      : { registry: { host: rule.source.host, repository: rule.source.repository } };
    saveTap.save({ command: "publish", environment, version: clean, accept_volume_loss: [], message: null }, [],
      { source, shown: { rule: rule.rule, generation: rule.generation } })
      .catch(() => undefined);
  };
  return (
    <SettingsSection id="automatic-deploys" title="Automatic deploys"
      description="Deploy each push or new image without a prompt.">
      {rules.map((rule) => {
        const source = rule.source;
        const onBranch = (name: string) => "branch" in source
          && view.sources.some((built) => (built.service === name || (built.shared_by ?? []).includes(name)) && built.repository_id === source.repository_id && built.branch === source.branch);
        const held = rule.ended ? [] : view.changed.filter((name) => rule.services.some((service) => service.name === name) || onBranch(name));
        return (
          <SettingsRow
            key={rule.rule}
            label={held.length > 0
              ? <span className="flex items-center gap-2"><TriangleAlertIcon className="size-4 shrink-0 text-warning" /><span>{deploys(rule)} on hold</span></span>
              : <span className={rule.ended ? "text-muted-foreground" : undefined}>{deploys(rule)}{rule.ended ? " · Revoked" : null}</span>}
            hint={held.length > 0 ? `${listed(held)} changed since you approved.`
              : staged ? "Save or discard your changes first."
              : rule.ended ? "Nothing deploys under it until you approve it again."
              : `Approved for ${listed(rule.services.map((service) => service.name))}.`}
            commit="none"
            control={(
              <div className="flex gap-2">
                {rule.ended ? null : <Button variant="outline" onClick={() => setEnding(rule)}>Revoke</Button>}
                <Button variant={held.length > 0 ? "default" : "outline"} disabled={clean === null} onClick={() => approve(rule)}>
                  Approve again
                </Button>
              </div>
            )}
          />
        );
      })}
      {rules.length === 0 ? (
        view.sources.length === 0 && (view.images ?? []).length === 0
          ? <SettingsEmpty title="No service builds from GitHub">Connect a service to a repository first.</SettingsEmpty>
          : <SettingsEmpty title="Not approved yet">Your next deploy asks to approve pushes.</SettingsEmpty>
      ) : null}
      {ending !== null ? (
        <RevokeDialog view={view} rule={ending} onClose={() => setEnding(null)}
          commit={async (signed) => { await writer.commit({ command: "approve_rule", environment, rule: signed }); }} />
      ) : null}
      {saveTap.sheet}
    </SettingsSection>
  );
}

function RevokeDialog({ view, rule, onClose, commit }: {
  view: RuleView;
  rule: AutoDeployRule;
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
      await commit(await answerRule(await draftEnd(view, rule)));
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
          <DialogDescription>
            {"branch" in rule.source ? `Pushes to ${rule.source.branch} stop deploying.` : `New images from ${sourceName(rule.source)} stop deploying.`}
          </DialogDescription>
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
