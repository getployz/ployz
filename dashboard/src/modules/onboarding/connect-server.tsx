import type { ReactNode } from "react";
import { useClusterName } from "#/modules/cluster-name/cluster-name.hooks";
import { InstallCommand } from "#/modules/machines/add-server/install-command";
import { useDefaultTraffic } from "./onboarding.hooks";

/** The first Server's install line, with its live progress. */
export function ConnectServer({ organizationSlug, hint }: { organizationSlug: string; hint?: ReactNode }) {
  const traffic = useDefaultTraffic(organizationSlug);
  const name = useClusterName(organizationSlug);
  return (
    <div className="flex min-w-0 flex-col gap-3">
      <p className="text-sm text-muted-foreground">{hint ?? "Run this on any Linux server as root."}</p>
      <InstallCommand organizationSlug={organizationSlug} cluster={{ name, traffic }} />
    </div>
  );
}
