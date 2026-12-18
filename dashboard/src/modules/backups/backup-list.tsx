import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { backupHint, backupMoment, byTier, TIER_LABEL } from "./backup-view";
import type { Backup } from "./backups";

export function BackupList({ backups }: { backups: readonly Backup[] }) {
  return byTier(backups).map(({ tier, backups: kept }) => (
    <SettingsSection key={tier} id={`backups-${tier}`} title={TIER_LABEL[tier]}>
      {kept.map((backup) => <SettingsRow key={backup.manifest} commit="none" label={backupMoment(backup)} hint={backupHint(backup)} />)}
    </SettingsSection>
  ));
}
