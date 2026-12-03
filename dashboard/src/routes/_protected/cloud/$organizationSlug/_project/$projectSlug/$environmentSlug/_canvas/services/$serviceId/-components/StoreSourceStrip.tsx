import { type ReactNode, useState } from "react";
import { useNavigate, useParams } from "@tanstack/react-router";
import type { EnvironmentRef } from "@ployz/sdk";
import { ArrowUpCircleIcon } from "lucide-react";
import { RelativeTime } from "#/components/relative-time";
import { CARD_CHILD } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Item, ItemActions, ItemContent, ItemMedia, ItemTitle } from "#/components/ui/item";
import { Spinner } from "#/components/ui/spinner";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { plural } from "#/lib/plural";
import { deploymentDestination } from "#/modules/config-store/deployments/run-search";
import { commitsBehind, newImage, offLatest, shortDigest, shortSha, useImageStates, useSourceStates } from "#/modules/config-store/store-freshness";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { useGithubWebOrigin } from "#/modules/github/github.queries";

type Source = { organizationSlug: string; environment: EnvironmentRef; serviceId: string };

export function StoreSourceRunning({ organizationSlug, environment, serviceId, fallback }: Source & { fallback?: ReactNode }) {
  const state = useSourceStates(organizationSlug, environment).get(serviceId);
  const image = useImageStates(organizationSlug, environment).get(serviceId);
  const githubWeb = useGithubWebOrigin();
  if (state?.running) {
    return (
      <span className="flex min-w-0 items-baseline gap-1">
        Running
        <a className="shrink-0 font-mono hover:underline" href={`${githubWeb}/${state.repository}/commit/${state.running.sha}`}
          target="_blank" rel="noreferrer">{shortSha(state.running)}</a>
        {state.running.title ? <span className="truncate">{state.running.title}</span> : null}
      </span>
    );
  }
  if (!state && image?.running) return <>Running <span className="font-mono">{shortDigest(image.running)}</span></>;
  return fallback ?? null;
}

export function StoreSourceStrip({ organizationSlug, environment, serviceId }: Source) {
  const state = useSourceStates(organizationSlug, environment).get(serviceId);
  const image = useImageStates(organizationSlug, environment).get(serviceId);
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const navigate = useNavigate();
  const writer = useStoreWriter(organizationSlug);
  const [deploying, setDeploying] = useState(false);

  const behind = state
    ? state.latest && !state.auto_deploy && offLatest(state)
      ? { service: state.service, words: gitWords(state), id: shortSha(state.latest), at: state.latest.at ? new Date(state.latest.at) : null }
      : null
    : image?.latest && newImage(image)
      ? { service: image.service, words: "Newer image", id: shortDigest(image.latest.digest), at: new Date(image.latest.changed_at * 1000) }
      : null;
  if (!behind) return null;

  async function deploy(service: string) {
    const id = crypto.randomUUID();
    setDeploying(true);
    const admitted = await writer.commit({ command: "admit", admit: "latest", id, environment, services: [service], message: null })
      .then(() => true, () => false);
    setDeploying(false);
    if (admitted) void navigate(deploymentDestination(params, id));
  }

  return (
    <Item variant="muted" className={CARD_CHILD}>
      <ItemMedia variant="icon" className="text-muted-foreground"><ArrowUpCircleIcon /></ItemMedia>
      <ItemContent className="min-w-0 flex-row items-baseline gap-2">
        <ItemTitle className="shrink-0">{behind.words}</ItemTitle>
        <span className="truncate text-muted-foreground">
          <span className="font-mono">{behind.id}</span>{behind.at ? <> · <RelativeTime date={behind.at} /></> : null}
        </span>
      </ItemContent>
      <ItemActions>
        <Button type="button" variant="outline" size="sm" disabled={deploying} onClick={() => void deploy(behind.service)}>
          {deploying ? <Spinner data-icon="inline-start" /> : null}Deploy
        </Button>
      </ItemActions>
    </Item>
  );
}

function gitWords(state: Parameters<typeof commitsBehind>[0]) {
  const count = commitsBehind(state);
  if (count !== null) return `${plural(count, "commit")} behind`;
  if (state.behind?.state === "older") return "Branch moved back";
  return state.behind?.state === "changed" ? "Branch changed" : "Branch moved";
}
