import { billingInngestFunctions } from "#/modules/billing/inngest-sync/sync";
import type { PloyzInngest } from "#/modules/inngest/client";
import { createScheduleGithubRepositorySync } from "#/modules/github/inngest-sync/scheduled";
import { createSyncGithubRepositories } from "#/modules/github/inngest-sync/sync";
import {
  createProcessGithubInstallationReceived,
  createProcessGithubInstallationRepositoriesReceived,
} from "#/modules/github/inngest-sync/webhook";
import { createEnsureClusterSealingKey } from "#/modules/sealing/sealing-backfill.inngest";
import { createCancelDriveDeploy, createDriveDeploy, createScheduleRegistryFollow } from "#/modules/driver/drive-deploy.inngest";
import {
  createScheduleClusterDomainSync,
  createSyncClusterDomain,
} from "#/modules/cluster-domain/sync.inngest";
import { createRetireServerAccess } from "#/modules/machines/server-access.inngest";
import { createPruneOrganizationChangeLog } from "#/collections/change-log/change-log.inngest";
import { createSweepExpiredVerifications } from "#/modules/identity/verification-sweep.inngest";
import { createSendUptimeAlerts } from "#/modules/uptime/alert-mail.inngest";
import { createUptimeMaintenanceFunctions } from "#/modules/uptime/maintenance.inngest";
import { createUptimeReconcileFunctions } from "#/modules/uptime/reconcile-checks.inngest";
import { createSweepOperationOutbox } from "#/modules/inngest/outbox.server";
import { createSendMail } from "#/modules/mail/mail.inngest";
import {
  createMailOpenedIncident,
  createSweepExpiredNotifications,
  createSweepServerDiskSpace,
} from "#/modules/notifications/notifications.inngest";
import { createCrashMailFunctions } from "#/modules/observe-ingest/crash-mail.inngest";
import { createWebAnalyticsFunctions } from "#/modules/web-analytics/web-analytics.inngest";
import { createDeliverPushTargets } from "#/modules/observe-ingest/push-target.inngest";
import { createScheduleAnonymousSweep, createTearDownAnonymousOrganization } from "#/modules/sandbox/teardown.inngest";
import type { PolarConfiguration } from "#/server/config.server";

/** Every function the worker registers. A new function goes here, and nowhere else. */
export function createWorkerFunctions(inngest: PloyzInngest, billingMode: PolarConfiguration["mode"]) {
  return [
    createProcessGithubInstallationReceived(inngest),
    createProcessGithubInstallationRepositoriesReceived(inngest),
    createSyncGithubRepositories(inngest),
    createScheduleGithubRepositorySync(inngest),
    createDriveDeploy(inngest),
    createCancelDriveDeploy(inngest),
    createScheduleRegistryFollow(inngest),
    createRetireServerAccess(inngest),
    createPruneOrganizationChangeLog(inngest),
    createSweepExpiredVerifications(inngest),
    createSyncClusterDomain(inngest),
    createScheduleClusterDomainSync(inngest),
    createEnsureClusterSealingKey(inngest),
    ...createUptimeMaintenanceFunctions(inngest),
    createSendUptimeAlerts(inngest),
    ...createUptimeReconcileFunctions(inngest),
    createSweepOperationOutbox(inngest),
    createSendMail(inngest),
    createSweepExpiredNotifications(inngest),
    createMailOpenedIncident(inngest),
    createSweepServerDiskSpace(inngest),
    ...createCrashMailFunctions(inngest),
    createDeliverPushTargets(inngest),
    ...createWebAnalyticsFunctions(inngest),
    createTearDownAnonymousOrganization(inngest),
    createScheduleAnonymousSweep(inngest),
    ...billingInngestFunctions(inngest, billingMode),
  ];
}
