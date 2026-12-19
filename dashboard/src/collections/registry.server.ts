import "@tanstack/react-start/server-only";
import type { ChangeSources } from "./change-log/declare";
import type { Projection } from "./change-log/projection.server";
import type { CollectionName } from "./read.contract";
import { canvasGroupsProjection, canvasPositionsProjection } from "#/modules/canvas/canvas.collection.server";
import { clusterDomainProjection } from "#/modules/cluster-domain/cluster-domain.collection.server";
import { organizationEnrollmentProjection } from "#/modules/machines/enrollment.collection.server";
import { organizationSetupProjection } from "#/modules/organization-setup/organization-setup.collection.server";
import { supportAccessProjection } from "#/modules/support-access/support-access.collection.server";

/** How each collection of `registry.ts` reads its rows. A collection without one doesn't compile. */
export const projections = {
  environment_canvas_node_position: canvasPositionsProjection,
  environment_canvas_group: canvasGroupsProjection,
  organization_enrollment: organizationEnrollmentProjection,
  organization_cluster_domain: clusterDomainProjection,
  organization_support_access: supportAccessProjection,
  organization_setup: organizationSetupProjection,
} satisfies Record<CollectionName, { sources: ChangeSources; project: Projection<object> }>;
