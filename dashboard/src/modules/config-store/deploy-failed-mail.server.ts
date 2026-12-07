import "@tanstack/react-start/server-only";
import type { DeploymentView } from "@ployz/sdk";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { cloudStore, storeTry } from "#/modules/config-store/store-sdk.server";
import type { ConfigDeploymentAdmittedEventData } from "#/modules/config-store/config-store.events";
import {
  buildInterrupted,
  buildNodeId,
  deploymentTrouble,
  nodeApplied,
  outcomeReason,
  shownNodeStatus,
  waitingServices,
} from "#/modules/config-store/store-deployments";
import { deployFailedMail, deployWaitingMail } from "#/modules/config-store/deploy-failed-mail";
import {
  emitNotification,
  resolveByResource,
  resolveNotification,
  resolveNotificationsByPrefix,
} from "#/modules/notifications/notifications.server";
import { queueOrganizationMail } from "#/modules/notifications/recipients.server";
import { organization } from "#/modules/organization/tables";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";

function failedServiceTarget(deployment: DeploymentView) {
  const failedBuilds = deployment.builds.filter((build) => build.status === "failed" && !buildInterrupted(build));
  const serviceNodes = deployment.nodes.filter((node) => node.type === "service");
  const failedNames = new Set([
    ...serviceNodes.filter((node) => node.outcome === "failed").map((node) => node.name),
    ...failedBuilds.map((build) => build.service),
  ]);
  const failedNodes = serviceNodes.filter((node) => failedNames.has(node.name));
  const singleNode = failedNodes.length === 1 ? failedNodes[0] : (failedNames.size === 0 && serviceNodes.length === 1 ? serviceNodes[0] : undefined);
  return { singleNode, failedBuild: failedBuilds[0] };
}

function waitingServiceTarget(deployment: DeploymentView) {
  const waiting = waitingServices(deployment);
  if (waiting.length !== 1) return { singleNode: undefined, waiting };
  const [only] = waiting;
  const serviceNode = deployment.nodes.find((node) => node.type === "service" && node.name === only?.service);
  return { singleNode: serviceNode, waiting };
}

export const notifyGithubDeployTrouble = Effect.fn("StoreDeployment.notifyTrouble")(function* (data: ConfigDeploymentAdmittedEventData) {
  if (data.trigger !== "github") return { skipped: "not started by GitHub" };
  const store = yield* cloudStore;
  const deployment = yield* storeTry(() => store.read(data.organizationId, { query: "deployment", id: data.deploymentId }));
  const trouble = deploymentTrouble(deployment);
  if (trouble === null) return { skipped: deployment.status };
  const sources = yield* storeTry(() => store.deploymentSources(data.deploymentId));
  const { drizzle } = yield* Database;
  const [org] = yield* drizzle.select({ name: organization.name, slug: organization.slug }).from(organization)
    .where(eq(organization.id, data.organizationId)).limit(1);
  if (org === undefined) return { skipped: "organization gone" };
  const { app } = yield* AppConfig;
  const mail = { origin: app.url.origin, organization: org, deployment, sources };
  const content = trouble === "failed" ? deployFailedMail(mail) : deployWaitingMail(mail);
  const { project, name: environment } = deployment.environment;
  const place = `${project} / ${environment}`;

  if (trouble === "failed") {
    const { singleNode, failedBuild } = failedServiceTarget(deployment);
    const failure = outcomeReason(deployment.outcome) ?? failedBuild?.message ?? (deployment.status === "unknown"
      ? "Ployz lost track of it partway through, so some of it may be live."
      : "It stopped before it said why.");
    const baseTarget = {
      kind: "deployment" as const,
      organizationSlug: org.slug,
      project,
      environment,
      deploymentId: deployment.id,
    };
    const target = failedBuild ? { ...baseTarget, job: buildNodeId(failedBuild.service) } : baseTarget;
    yield* emitNotification({
      organizationId: data.organizationId,
      kind: "deploy-failed",
      dedupeKey: singleNode ? `deploy-failed:${data.environmentId}:${singleNode.id}` : `deploy-failed:${data.environmentId}`,
      severity: "destructive",
      title: content.title,
      body: `${place} · ${failure}`,
      target,
      resourceKind: singleNode ? "service" : "environment",
      resourceId: singleNode ? singleNode.id : data.environmentId,
    });
  } else {
    const { singleNode, waiting } = waitingServiceTarget(deployment);
    const detail = waiting.map(({ service, reason }) => `${service}: ${reason}`).join("; ");
    yield* emitNotification({
      organizationId: data.organizationId,
      kind: "deploy-failed",
      dedupeKey: singleNode ? `deploy-failed:${data.environmentId}:${singleNode.id}` : `deploy-failed:${data.environmentId}`,
      severity: "warning",
      title: content.title,
      body: detail ? `${place} · ${detail}` : `${place} · Waiting to deploy.`,
      target: {
        kind: "deployment",
        organizationSlug: org.slug,
        project,
        environment,
        deploymentId: deployment.id,
      },
      resourceKind: singleNode ? "service" : "environment",
      resourceId: singleNode ? singleNode.id : data.environmentId,
    });
  }

  const mailed = yield* queueOrganizationMail({
    organizationId: data.organizationId,
    type: "deploy-failed",
    key: `deployment:${data.deploymentId}:${trouble}`,
    content,
  });
  return { mailed };
});

const resolveRemovedDeploymentNotifications = Effect.fn("StoreDeployment.resolveRemovedNotifications")(function* (
  organizationId: string,
  environmentId: string,
  nodes: DeploymentView["nodes"],
) {
  yield* resolveByResource(organizationId, "environment", environmentId);
  yield* resolveNotificationsByPrefix(organizationId, `deploy-failed:${environmentId}`);
  yield* resolveNotificationsByPrefix(organizationId, `domain-attention:${environmentId}`);
  for (const node of nodes) {
    if (node.type === "service") yield* resolveByResource(organizationId, "service", node.id);
    else if (node.type === "volume") yield* resolveByResource(organizationId, "volume", node.id);
  }
});

export const resolveCleanDeployNotifications = Effect.fn("StoreDeployment.resolveCleanNotifications")(function* (
  organizationId: string,
  environmentId: string,
  deploymentId: string,
) {
  const store = yield* cloudStore;
  const deployment = yield* storeTry(() => store.read(organizationId, { query: "deployment", id: deploymentId }));
  if (deployment.status !== "applied" || deploymentTrouble(deployment) !== null) return;
  if (deployment.remove) {
    yield* resolveRemovedDeploymentNotifications(organizationId, environmentId, deployment.nodes);
    return;
  }
  for (const node of deployment.nodes) {
    const status = shownNodeStatus(node);
    if (node.type === "volume") {
      if (status === "removed") yield* resolveByResource(organizationId, "volume", node.id);
      continue;
    }
    if (node.type !== "service") continue;
    if (status === "removed") {
      yield* resolveByResource(organizationId, "service", node.id);
      yield* resolveNotificationsByPrefix(organizationId, `domain-attention:${environmentId}:${node.name}`);
    } else if (status === "deployed") {
      yield* resolveNotification(organizationId, `deploy-failed:${environmentId}:${node.id}`);
      yield* resolveNotification(organizationId, `crash:${node.id}`);
    } else if (nodeApplied(status)) {
      yield* resolveNotification(organizationId, `deploy-failed:${environmentId}:${node.id}`);
    }
  }
  if (deployment.services.length === 0) {
    yield* resolveNotificationsByPrefix(organizationId, `deploy-failed:${environmentId}`);
  }
});
