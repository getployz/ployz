import type { ReactNode } from "react";
import type { Staged, StagedBy } from "@ployz/sdk";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useParams, useRouteContext } from "@tanstack/react-router";
import { docsUrl } from "#/lib/docs";
import { ENVIRONMENT_ROUTE_FROM, PREVIEW_SETTINGS_ROUTE_TO } from "#/lib/environment-routes";
import type { ChangeGroup } from "#/modules/config-store/store-deployments";
import { askOf, byAuthor, namesAuthors } from "#/modules/deploy-asks/authored";
import type { DeployAskReason } from "#/modules/deploy-asks/deploy-ask";
import { dismissAsksServerFn } from "#/modules/deploy-asks/deploy-asks.functions";
import { environmentAsksOptions } from "#/modules/deploy-asks/deploy-asks.queries";
import type { Authored } from "./EnvironmentChangesReview";

const LOCAL_MCP_DOCS = docsUrl("/docs/account/deploy-with-ai-agents#switch-from-remote-mcp-to-local-mcp");

export function useEnvironmentAsks(organizationSlug: string, environmentId: string) {
  const data = useQuery(environmentAsksOptions(organizationSlug, environmentId)).data;
  return { asks: data?.asks ?? [] };
}

function WhyItWaits({ reason }: { reason: DeployAskReason }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const setting = (hash: string, text: ReactNode) => (
    <>{text} · <Link className="underline underline-offset-2" to={PREVIEW_SETTINGS_ROUTE_TO} params={params} search={{ environment: params.environmentSlug }} hash={hash}>Change</Link></>
  );
  switch (reason) {
    case "remote": return <>Remote MCP can't deploy · <a className="underline underline-offset-2" href={LOCAL_MCP_DOCS} target="_blank" rel="noreferrer">Use Local MCP</a></>;
    case "ask_first": return setting("agent-deploys", <>Agents ask first in {params.environmentSlug}</>);
    case "destructive": return setting("destructive-deploys", "Deleting data asks first");
    case "signature": return "Needs your passkey";
  }
}

export function useStagedAuthors({ organizationSlug, environmentId, groups, staged, asks, discard }: {
  organizationSlug: string;
  environmentId: string;
  groups: ChangeGroup[];
  staged: readonly Staged[];
  asks: ReturnType<typeof useEnvironmentAsks>["asks"];
  discard: (paths: readonly string[]) => Promise<void>;
}) {
  const viewer = useRouteContext({ from: "/_protected" }).session.user.id;
  const queryClient = useQueryClient();
  const split = byAuthor(groups, staged);
  if (!namesAuthors(split, viewer)) return { groups, authors: undefined satisfies Authored[] | undefined };
  const nameOf = (by: StagedBy) => by.agent?.client ?? (by.user === viewer ? "You" : by.name);
  const authors = split.map(({ key, by, at, groups: theirs, discardPaths }): Authored => {
    const ask = askOf(asks, by);
    const ids = asks.filter((one) => by !== null && askOf([one], by) !== undefined).map((one) => one.id);
    const onDiscard = by !== null && (discardPaths.length > 0 || ids.length > 0) ? () => {
      void (discardPaths.length > 0 ? discard(discardPaths) : Promise.resolve())
        .then(() => ids.length > 0 ? dismissAsksServerFn({ data: { organizationSlug, environmentId, ids } }) : undefined)
        .then(() => queryClient.invalidateQueries({ queryKey: environmentAsksOptions(organizationSlug, environmentId).queryKey }));
    } : undefined;
    return {
      key, name: by === null ? null : nameOf(by), at: at === null ? null : new Date(at * 1000),
      why: ask === undefined ? undefined : <WhyItWaits reason={ask.reason} />, groups: theirs, onDiscard,
    };
  });
  return { groups, authors };
}
