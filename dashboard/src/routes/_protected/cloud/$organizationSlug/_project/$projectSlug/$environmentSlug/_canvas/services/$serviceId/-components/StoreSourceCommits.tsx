import { useState } from "react";
import { useNavigate, useParams } from "@tanstack/react-router";
import type { EnvironmentRef, SourceCommit } from "@ployz/sdk";
import { RelativeTime } from "#/components/relative-time";
import { SettingsRow } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { deploymentDestination } from "#/modules/config-store/deployments/run-search";
import { commitsBehind, newImage, offLatest, shortDigest, shortSha, useImageStates, useSourceStates } from "#/modules/config-store/store-freshness";
import { plural } from "#/lib/plural";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { useGithubWebOrigin } from "#/modules/github/github.queries";

export function StoreSourceCommits({ organizationSlug, environment, serviceId }: {
  organizationSlug: string; environment: EnvironmentRef; serviceId: string;
}) {
  const state = useSourceStates(organizationSlug, environment).get(serviceId);
  const image = useImageStates(organizationSlug, environment).get(serviceId);
  const githubWeb = useGithubWebOrigin();
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const navigate = useNavigate();
  const writer = useStoreWriter(organizationSlug);
  const [deploying, setDeploying] = useState(false);

  async function deployLatest(service: string) {
    const id = crypto.randomUUID();
    setDeploying(true);
    const admitted = await writer.commit({ command: "admit", admit: "latest", id, environment, services: [service], message: null })
      .then(() => true, () => false);
    setDeploying(false);
    if (admitted) void navigate(deploymentDestination(params, id));
  }

  const deployButton = (service: string, enabled: boolean) => (
    <Button type="button" variant="outline" size="sm" disabled={!enabled || deploying} onClick={() => void deployLatest(service)}>
      {deploying ? <Spinner data-icon="inline-start" /> : null}Deploy latest
    </Button>
  );

  if (!state && image && (image.running !== undefined || image.latest !== undefined)) {
    const changed = image.latest ? new Date(image.latest.changed_at * 1000) : null;
    return <>
      {image.running ? <SettingsRow label="Running" commit="none" hint={<span className="font-mono">{shortDigest(image.running)}</span>} /> : null}
      {image.latest ? (
        <SettingsRow label="Latest" commit="none"
          hint={<>
            <span className="font-mono">{shortDigest(image.latest.digest)}</span>
            {newImage(image) && changed ? <span className="block">New image · <RelativeTime date={changed} /></span> : null}
          </>}
          control={deployButton(image.service, newImage(image))} />
      ) : null}
    </>;
  }
  if (!state || (state.running === null && state.latest === null)) return null;
  const commitLink = (commit: SourceCommit) => (
    <span className="flex min-w-0 items-baseline gap-2">
      <a className="shrink-0 font-mono hover:underline" href={`${githubWeb}/${state.repository}/commit/${commit.sha}`}
        target="_blank" rel="noreferrer">{shortSha(commit)}</a>
      {commit.title ? <span className="truncate">{commit.title}</span> : null}
    </span>
  );
  const count = commitsBehind(state);
  const words = count !== null ? `${plural(count, "commit")} behind` : state.behind?.state === "changed" ? "Branch changed" : null;
  const at = state.latest?.at ? new Date(state.latest.at) : null;

  return <>
    {state.running ? <SettingsRow label="Running" commit="none" hint={commitLink(state.running)} /> : null}
    {state.latest ? (
      <SettingsRow label="Latest" commit="none"
        hint={<>
          {commitLink(state.latest)}
          {words || at ? (
            <span className="block">
              {words}{words && at ? " · " : null}{at ? <RelativeTime date={at} /> : null}
            </span>
          ) : null}
        </>}
        control={deployButton(state.service, offLatest(state))} />
    ) : null}
  </>;
}
