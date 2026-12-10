import type { AgentVia, DeploymentSummary, Staged, StagedBy } from "@ployz/sdk";

export const DEPLOY_ASK_REASONS = ["remote", "ask_first", "destructive", "signature"] as const;
export type DeployAskReason = (typeof DEPLOY_ASK_REASONS)[number];

export const DEPLOY_ASK_SETTLED = ["deployed", "discarded", "replaced"] as const;
export type DeployAskSettled = (typeof DEPLOY_ASK_SETTLED)[number];

export type AskedKey = { readonly key: string; readonly at: number };

export type Asker = { readonly user: string; readonly client: string; readonly via: AgentVia };

export type Shipped = { readonly id: string; readonly number: number | null; readonly admitted_by: string | null; readonly admitted_at: number };

export type Standing =
  | { readonly status: "waiting"; readonly count: number }
  | { readonly status: "deployed"; readonly deployment: Shipped }
  | { readonly status: "discarded"; readonly by: string | null; readonly at: number | null };

export const stagedAs = (by: StagedBy, asker: Asker) =>
  by.user === asker.user && by.agent?.client === asker.client && by.agent.via === asker.via;

export const stagerName = (by: StagedBy) => by.agent?.client ?? by.name;

export const standing = (
  ask: { readonly id: string; readonly keys: readonly AskedKey[]; readonly asker: Asker; readonly after: number | null; readonly upload: boolean },
  staged: readonly Staged[],
  deployments: readonly DeploymentSummary[],
  changes: number,
): Standing => {
  const shippedBy = (deployment: DeploymentSummary): Standing =>
    ({ status: "deployed", deployment: { id: deployment.id, number: deployment.number ?? null, admitted_by: deployment.admitted_by ?? null, admitted_at: deployment.admitted_at } });
  const own = deployments.find((deployment) => deployment.id === ask.id);
  if (own !== undefined) return shippedBy(own);
  const since = deployments
    .filter((deployment) => deployment.number != null && (ask.after === null || deployment.number > ask.after))
    .sort((left, right) => (left.number ?? 0) - (right.number ?? 0));
  if (ask.keys.length === 0 && !ask.upload) {
    const first = since[0];
    if (first !== undefined) return shippedBy(first);
    return changes === 0 ? { status: "discarded", by: null, at: null } : { status: "waiting", count: 0 };
  }
  const rows = ask.keys.map((asked) => ({ asked, now: staged.find((row) => row.key === asked.key) }));
  const live = rows.flatMap(({ now }) => now !== undefined && now.path !== undefined && stagedAs(now.by, ask.asker) ? [now] : []);
  const shipped = since.find((deployment) => (deployment.staged_by ?? []).some((by) => stagedAs(by, ask.asker)));
  if (shipped !== undefined && rows.length > 0) return shippedBy(shipped);
  if (live.length > 0 || rows.length === 0) return { status: "waiting", count: live.length };
  const taken = rows.flatMap(({ now }) => now !== undefined && !stagedAs(now.by, ask.asker) ? [now] : [])
    .sort((left, right) => right.at - left.at)[0];
  return taken === undefined ? { status: "discarded", by: null, at: null } : { status: "discarded", by: stagerName(taken.by), at: taken.at };
};

const VIA_LABEL = {
  local_mcp: "Local MCP",
  remote_mcp: "Remote MCP",
  cli: "CLI",
  ci: "CI",
  dashboard: "Ployz agent",
} satisfies Record<AgentVia, string>;

export const viaLabel = (via: AgentVia) => VIA_LABEL[via];

const plural = (count: number, one: string) => `${count} ${one}${count === 1 ? "" : "s"}`;

const reasonText = (reason: DeployAskReason, environment: string) => {
  switch (reason) {
    case "remote": return "Remote MCP can't deploy";
    case "ask_first": return `${environment} asks a person before agents deploy`;
    case "destructive": return "it deletes data, so a person confirms it";
    case "signature": return "it needs a person's passkey";
  }
};

export const askedText = ({ count, others, place, environment, reason, url, upload }: {
  count: number; others: number; place: string; environment: string; reason: DeployAskReason; url: string; upload: boolean;
}) => [
  count > 0 ? `Staged ${plural(count, "change")} in ${place}.` : upload ? `Uploaded your source for ${place}.` : `Asked to deploy ${place}.`,
  ...others > 0 ? [`${plural(others, "other staged change")} in ${place} ${others === 1 ? "ships" : "ship"} with ${count > 0 ? "them" : "it"}.`] : [],
  `Not deployed: ${reasonText(reason, environment)}. A person deploys ${count > 0 ? "them" : "it"} from ${url}.`,
  ...count > 0 ? ["They stay staged under your name."] : [],
  ...reason === "remote" ? ["To deploy on your own, connect with Local MCP (ployz mcp)."] : [],
].join(" ");

export const settledText = (standing: Exclude<Standing, { status: "waiting" }>, { count, place }: { count: number; place: string }) => {
  if (standing.status === "discarded") {
    const changes = count > 0 ? `your ${plural(count, "change")} in ${place}` : `your deploy of ${place}`;
    return standing.by === null ? `Someone discarded ${changes}.` : `${standing.by} discarded ${changes}.`;
  }
  const { number, admitted_by } = standing.deployment;
  const shipped = number === null ? "Deployed" : `Deployed in #${number}`;
  return `${shipped}${admitted_by ? ` by ${admitted_by}` : ""}. ${count > 0 ? `Your ${plural(count, "change")} ${count === 1 ? "ships" : "ship"} with it.` : "Your deploy ships with it."}`;
};
