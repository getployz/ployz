import { useState } from "react";
import type { AutoDeployRule, EnvironmentRef, RuleView, Signed } from "@ployz/sdk";
import { TriangleAlertIcon } from "lucide-react";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { SettingsEmpty } from "#/components/settings/settings-list";
import { Button } from "#/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Spinner } from "#/components/ui/spinner";
import { ruleQuery, useStoreView } from "#/modules/config-store/store-view.queries";
import { showRefusalInline, useStoreWriter } from "#/modules/config-store/store-write";
import { StoreRefused } from "#/lib/refusal";
import { prepareSaveTapServerFn } from "#/modules/deploy-approval/deploy-tap.functions";
import { keptAnswer } from "#/modules/deploy-approval/kept-answer";
import { keptRules, sourceName } from "#/modules/deploy-approval/source-step";
import type { Approval } from "#/modules/passkeys/browser-session";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import { PasskeyDeclined } from "#/modules/passkeys/passkey-statement";
import { type Problem, refusalProblem } from "#/modules/passkeys/passkey-trouble";
import { writeFailure } from "#/modules/previews/preview-writes";
import { approveRuleEnd, RuleRefused } from "./auto-deploy-rule";

type Place = { organizationSlug: string; projectSlug: string; environmentSlug: string };

const listed = (names: readonly string[]) =>
  names.length <= 1 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;

const deploys = (rule: AutoDeployRule) => "branch" in rule.source
  ? <>Pushes to <span className="font-mono">{rule.source.branch}</span></>
  : <>Images pushed to <span className="font-mono">{sourceName(rule.source)}</span></>;

export function StoreAutomaticDeploys({ organizationSlug, projectSlug, environmentSlug }: Place) {
  const environment = { project: projectSlug, environment: environmentSlug };
  const read = useStoreView(organizationSlug, ruleQuery(environment));
  const writer = useStoreWriter(organizationSlug);
  const [ending, setEnding] = useState<AutoDeployRule | null>(null);
  if (!read.ok) return null;
  const view = read.value;
  const rules = keptRules(view).filter((rule) => rule.preview === undefined);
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
            hint={held.length > 0 ? `${listed(held)} changed. Your next deploy resumes it.`
              : rule.ended ? "Your next deploy starts it again."
              : `Deploys ${listed(rule.services.map((service) => service.name))}.`}
            commit="none"
            control={rule.ended ? null : <Button variant="outline" onClick={() => setEnding(rule)}>Revoke</Button>}
          />
        );
      })}
      {rules.length === 0 ? (
        view.sources.length === 0 && (view.images ?? []).length === 0
          ? <SettingsEmpty title="No service builds from GitHub">Connect a service to a repository first.</SettingsEmpty>
          : <SettingsEmpty title="No automatic deploys">Turn on Auto-deploy for a service. It starts with your next deploy.</SettingsEmpty>
      ) : null}
      {ending !== null ? (
        <RevokeDialog organizationSlug={organizationSlug} environment={environment} view={view} rule={ending} onClose={() => setEnding(null)}
          commit={async (signed) => {
            const write = writer.commit({ command: "approve_rule", environment, rule: signed });
            showRefusalInline(write);
            await write;
          }} />
      ) : null}
    </SettingsSection>
  );
}

async function ruleGate(organizationSlug: string, environment: EnvironmentRef) {
  const read = await prepareSaveTapServerFn({ data: { organizationSlug, environment, gate: true } }).catch(() => null);
  const tap = read?.kind === "view" ? read.tap : null;
  if (tap?.kind === "refused" && tap.passkey === "untrusted") throw new PasskeyDeclined(tap);
  return tap?.kind === "ready" ? tap : null;
}

function RevokeDialog({ organizationSlug, environment, view, rule, onClose, commit }: {
  organizationSlug: string;
  environment: EnvironmentRef;
  view: RuleView;
  rule: AutoDeployRule;
  onClose: () => void;
  commit: (rule: Signed) => Promise<void>;
}) {
  const [busy, setBusy] = useState<"passkey" | "revoking" | null>(null);
  const [failed, setFailed] = useState<Problem | null>(null);
  const [unanswered, setUnanswered] = useState(false);
  const [revocations] = useState(() => keptAnswer<Approval<Signed>>());
  const owner = useSessionOwner(organizationSlug);

  const end = async () => {
    if (busy !== null) return;
    setBusy("passkey");
    setFailed(null);
    try {
      const signed = await revocations.of(rule.rule, async () => approveRuleEnd(owner, await ruleGate(organizationSlug, environment), view, rule));
      setBusy("revoking");
      await signed.send(commit);
      onClose();
    } catch (error) {
      setUnanswered(false);
      if (error instanceof PasskeyDeclined) return setFailed(error.problem);
      if (error instanceof RuleRefused) return setFailed({ message: error.message });
      if (error instanceof StoreRefused) {
        revocations.drop();
        return setFailed({ ...refusalProblem(error), message: writeFailure(error) });
      }
      setUnanswered(true);
      setFailed({ message: writeFailure(error) });
    } finally {
      setBusy(null);
    }
  };

  return (
    <Dialog open onOpenChange={(next) => { if (!next && busy === null) onClose(); }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Revoke automatic deploys?</DialogTitle>
          <DialogDescription>
            {"branch" in rule.source ? `Pushes to ${rule.source.branch} stop deploying.` : `New images from ${sourceName(rule.source)} stop deploying.`}
          </DialogDescription>
        </DialogHeader>
        {failed !== null ? <ProblemAlert problem={failed} organizationSlug={organizationSlug} from="rule" /> : null}
        <DialogFooter>
          <DialogClose render={<Button variant="outline" disabled={busy !== null} />}>Cancel</DialogClose>
          <Button disabled={busy !== null} onClick={() => void end()}>
            {busy === null ? null : <Spinner data-icon="inline-start" />}
            {busy === "revoking" ? "Revoking…" : unanswered ? "Try again" : "Revoke"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
