import type { ReactNode } from "react";
import { CircleArrowUpIcon } from "lucide-react";
import { CARD_CHILD } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Item, ItemActions, ItemContent, ItemMedia, ItemTitle } from "#/components/ui/item";
import { ruleQuery, useStoreView, useUnstagedVersion } from "#/modules/config-store/store-view.queries";
import { settingText } from "#/modules/config-store/store-services";
import { useSaveTap } from "#/modules/deploy-approval/save-sheet";
import { keptRules, priorOf, type SourceOn } from "#/modules/deploy-approval/source-step";
import type { StoreService } from "./StoreServiceDrawer";

export type SourceApproval = {
  needs: string | null;
  approve: () => void;
  ready: boolean;
  sheet: ReactNode;
};

export function useSourceApproval(state: StoreService): SourceApproval {
  const read = useStoreView(state.organizationSlug, ruleQuery(state.environment));
  const clean = useUnstagedVersion(state.organizationSlug, state.environment).version;
  const saveTap = useSaveTap(state.organizationSlug);
  const name = state.service.private_dns;
  const view = read.ok ? read.value : null;
  const preview = view !== null && keptRules(view).some((kept) => kept.preview !== undefined);
  const image = state.source === "image" ? (view?.images ?? []).find((candidate) => candidate.service === name) : undefined;
  const built = state.source === "git" ? view?.sources.find((candidate) => candidate.service === name
    && candidate.repository === settingText(state.rows.get("repository")?.value)
    && candidate.branch === settingText(state.rows.get("branch")?.value)) : undefined;
  const on: SourceOn | undefined = image?.needs_rule === true && image.registry !== undefined ? { registry: image.registry }
    : built?.needs_rule === true && built.branch ? { repository_id: built.repository_id, branch: built.branch } : undefined;
  const auto = state.rows.get("autoDeploy");
  const autoOn = settingText(auto?.value ?? auto?.default) === "true";
  const needs = !autoOn || preview || on === undefined ? null
    : "registry" in on ? "New images need approval" : "Pushes need approval";
  const approve = () => {
    if (view === null || on === undefined || clean === null) return;
    saveTap.save({ command: "publish", environment: state.environment, version: clean, accept_volume_loss: [], message: null }, [],
      { source: on, shown: priorOf(view, on) })
      .catch(() => undefined);
  };
  return { needs, approve, ready: clean !== null, sheet: saveTap.sheet };
}

export function SourceApprovalStrip({ approval }: { approval: SourceApproval }) {
  if (approval.needs === null) return null;
  return (
    <Item className={`${CARD_CHILD} bg-muted/50`}>
      <ItemMedia variant="icon" className="text-muted-foreground"><CircleArrowUpIcon /></ItemMedia>
      <ItemContent><ItemTitle>{approval.needs}</ItemTitle></ItemContent>
      <ItemActions>
        <Button variant="outline" size="sm" disabled={!approval.ready} onClick={approval.approve}>Approve</Button>
      </ItemActions>
    </Item>
  );
}
