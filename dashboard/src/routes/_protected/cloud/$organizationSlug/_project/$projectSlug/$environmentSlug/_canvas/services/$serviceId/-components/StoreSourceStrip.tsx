import type { ReactNode } from "react";
import type { EnvironmentRef } from "@ployz/sdk";
import { ArrowUpCircleIcon } from "lucide-react";
import { CARD_CHILD } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Item, ItemActions, ItemContent, ItemMedia, ItemTitle } from "#/components/ui/item";
import { type Available, availableUpdate, shortDigest, shortSha, useImageStates, useSourceStates } from "#/modules/config-store/store-freshness";
import { useGithubWebOrigin } from "#/modules/github/github.queries";

type Source = { organizationSlug: string; environment: EnvironmentRef; serviceId: string };

/** What runs now, and the version a staged update moves it to. */
export function StoreSourceRunning({ organizationSlug, environment, serviceId, fallback, staged }: Source & { fallback?: ReactNode; staged?: string }) {
  const state = useSourceStates(organizationSlug, environment).get(serviceId);
  const image = useImageStates(organizationSlug, environment).get(serviceId);
  const githubWeb = useGithubWebOrigin();
  if (state?.running) {
    return (
      <span className="flex min-w-0 items-baseline gap-1">
        Running
        <a className="shrink-0 font-mono hover:underline" href={`${githubWeb}/${state.repository}/commit/${state.running.sha}`}
          target="_blank" rel="noreferrer">{shortSha(state.running)}</a>
        {staged ? <span className="shrink-0 font-mono text-changed-deep">→ {staged}</span> : null}
        {state.running.title ? <span className="truncate">{state.running.title}</span> : null}
      </span>
    );
  }
  if (!state && image?.running) {
    return <>Running <span className="font-mono">{shortDigest(image.running)}</span>{staged ? <span className="font-mono text-changed-deep"> → {staged}</span> : null}</>;
  }
  return fallback ?? null;
}

export function StoreSourceStrip({ organizationSlug, environment, serviceId, onUpdate }: Source & { onUpdate: (update: Available["update"]) => void }) {
  const state = useSourceStates(organizationSlug, environment).get(serviceId);
  const image = useImageStates(organizationSlug, environment).get(serviceId);
  const update = availableUpdate(state, image);
  if (!update) return null;

  return (
    <Item variant="muted" className={CARD_CHILD}>
      <ItemMedia variant="icon" className="text-muted-foreground"><ArrowUpCircleIcon /></ItemMedia>
      <ItemContent className="min-w-0 flex-row flex-wrap items-baseline gap-x-2">
        <ItemTitle className="shrink-0">Update available</ItemTitle>
        <span className="truncate text-muted-foreground">
          <span className="font-mono">{update.from} → {update.to}</span>{update.words ? <> · {update.words}</> : null}
        </span>
      </ItemContent>
      <ItemActions>
        <Button type="button" variant="outline" size="sm" onClick={() => onUpdate(update.update)}>Update</Button>
      </ItemActions>
    </Item>
  );
}
