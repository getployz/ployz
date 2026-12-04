import { SettingsRow } from "#/components/settings/settings-section";
import { Switch } from "#/components/ui/switch";
import { useCommitHold } from "#/components/store-write/use-commit-hold";
import { settingText } from "#/modules/config-store/store-services";
import { ruleQuery, useStoreView } from "#/modules/config-store/store-view.queries";
import { keptRules, sameSource } from "#/modules/deploy-approval/source-step";
import { useImageStates } from "#/modules/config-store/store-freshness";
import type { StoreService } from "./StoreServiceDrawer";

const FOLLOWS = {
  git: "Deploy the Environment's Saved State on each GitHub App push to its branch. Takes effect at once.",
  image: "Deploy each new image of this tag.",
} as const;

export function StoreAutoDeploy({ state }: { state: StoreService }) {
  const row = state.rows.get("autoDeploy");
  const [current, hold] = useCommitHold(settingText(row?.value ?? row?.default));
  const paused = usePaused(state);
  const followable = useImageStates(state.organizationSlug, state.environment);
  if (!row || (state.source !== "git" && state.source !== "image")) return null;
  const image = settingText(state.rows.get("image")?.value);
  const saved = state.service.change !== "create";
  if (state.source === "image" && (image.includes("@sha256:") || state.rows.get("registryCredential")?.value != null
    || (saved && (state.changes.has("image") || state.changes.has("registryCredential") || !followable.has(state.service.id))))) return null;
  const hint = paused === "unsigned" ? "Starts with your next deploy."
    : paused === "uncovered" ? "Paused. Your next deploy resumes it."
    : (state.source === "git" && row.note) || FOLLOWS[state.source];
  return (
    <SettingsRow label="Auto-deploy" hint={hint} commit="change" control={
      <Switch id="setting-autoDeploy" aria-label="Auto-deploy" checked={current === "true"}
        onCheckedChange={(next) => hold(String(next), state.set("autoDeploy", next))} />
    } />
  );
}

function usePaused(state: StoreService): "unsigned" | "uncovered" | null {
  const read = useStoreView(state.organizationSlug, ruleQuery(state.environment));
  if (!read.ok) return null;
  const view = read.value;
  const name = state.service.private_dns;
  const built = view.sources.find((source) => source.service === name);
  const image = (view.images ?? []).find((candidate) => candidate.service === name);
  const on = image?.paused === true && image.registry !== undefined ? { registry: image.registry }
    : built?.paused === true && built.branch ? { repository_id: built.repository_id, branch: built.branch } : null;
  if (on === null) return null;
  return keptRules(view).some((rule) => rule.preview === undefined && sameSource(rule.source, on)) ? "uncovered" : "unsigned";
}
