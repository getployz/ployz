import { InstallCommand } from "#/modules/machines/add-server/install-command";
import { useDefaultTraffic } from "./onboarding.hooks";

export function ConnectServer({ organizationSlug }: { organizationSlug: string }) {
  const traffic = useDefaultTraffic(organizationSlug);
  return (
    <div className="flex min-w-0 flex-col gap-3">
      <p className="text-sm text-muted-foreground">Run this on any Linux server as root.</p>
      <InstallCommand organizationSlug={organizationSlug} cluster={{ traffic }} />
    </div>
  );
}
