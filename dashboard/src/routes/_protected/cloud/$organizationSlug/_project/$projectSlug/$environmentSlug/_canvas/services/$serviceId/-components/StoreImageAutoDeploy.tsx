import { SettingsRow } from "#/components/settings/settings-section";
import { Switch } from "#/components/ui/switch";
import { useCommitHold } from "#/components/store-write/use-commit-hold";
import { settingText } from "#/modules/config-store/store-services";
import type { StoreService } from "./StoreServiceDrawer";

export function StoreImageAutoDeploy({ state, approve }: { state: StoreService; approve: () => void }) {
  const row = state.rows.get("autoDeploy");
  const [current, hold] = useCommitHold(settingText(row?.value ?? row?.default));
  if (!row) return null;
  return (
    <SettingsRow label="Auto-deploy" hint="Deploy each new image of this tag." commit="change" control={
      <Switch id="setting-autoDeploy" aria-label="Auto-deploy" checked={current === "true"}
        onCheckedChange={(next) => {
          hold(String(next), state.set("autoDeploy", next));
          if (next) approve();
        }} />
    } />
  );
}
