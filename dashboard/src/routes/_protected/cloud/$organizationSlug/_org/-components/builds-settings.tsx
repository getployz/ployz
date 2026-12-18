import { Link } from "@tanstack/react-router";
import { ChevronRightIcon, ServerIcon } from "lucide-react";
import { SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { volumeSupportText } from "#/modules/machines/server-status";
import { useServerList, type ServerListItem } from "#/modules/machines/use-servers";

/** Which Servers run Image Builds. */
export function BuildsSettings({ organizationSlug }: { organizationSlug: string }) {
  return <BuildServers organizationSlug={organizationSlug} />;
}

function buildSummary({ machine }: ServerListItem) {
  if (!machine.acceptsBuilds) return "Doesn’t run builds";
  if (machine.building) return "Building now";
  return `Up to ${machine.effectiveBuildConcurrency} at once`;
}

/** Which Servers take builds, read-only: each Server's own page holds its switch. */
function BuildServers({ organizationSlug }: { organizationSlug: string }) {
  const { state, servers } = useServerList(organizationSlug);
  if (state === "loading") {
    return (
      <SettingsSection id="build-servers" title="Your servers">
        <Skeleton aria-hidden="true" className="h-14 w-full rounded-lg" />
        <Skeleton aria-hidden="true" className="h-14 w-full rounded-lg" />
      </SettingsSection>
    );
  }
  if (servers.length === 0) return null;
  const building = servers.filter((server) => server.machine.acceptsBuilds).length;
  return (
    <SettingsSection id="build-servers" title="Your servers"
      description={`${building} of ${servers.length} run builds.`}>
      <SettingsList label="Servers">
        {servers.map((server) => (
          <SettingsListItem
            key={server.machine.id}
            media={<ServerIcon />}
            label={server.name}
            hint={(
              <>
                {buildSummary(server)} · {volumeSupportText(server.machine.storage)}
                {server.machine.daemonVersion ? <> · <span className="font-mono">{server.machine.daemonVersion}</span></> : null}
              </>
            )}
            commit="none"
            actions={(
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={`Open ${server.name}`}
                nativeButton={false}
                render={<Link to="/cloud/$organizationSlug/~/servers/$serverId" params={{ organizationSlug, serverId: server.machine.id }} />}
              >
                <ChevronRightIcon />
              </Button>
            )}
          />
        ))}
      </SettingsList>
    </SettingsSection>
  );
}
