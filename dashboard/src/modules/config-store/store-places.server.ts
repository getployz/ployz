import "@tanstack/react-start/server-only";
import { type SQL, sql } from "drizzle-orm";
import { Effect } from "effect";
import { namespaceOf, runtimeName } from "#/modules/config-store/store-deployments";
import { Database } from "#/server/database.server";

/** Where an Environment sits: its name and its Project's. Null when the Environment is gone. */
export const environmentPlace = Effect.fn("StorePlaces.environmentPlace")(function* (environmentId: string) {
  const { drizzle } = yield* Database;
  const [place] = yield* drizzle.execute<{ environment: string; project: string }>(sql`
    select e.name as environment, p.name as project
    from config_environment e join config_project p on p.id = e.project_id
    where e.id = ${environmentId}`, "objects");
  return place ?? null;
});

/**
 * The Service an Engine `namespace/name` runs: its id and slug as the Store applied it under that Private DNS name, else
 * as the latest Saved revision names it, with its Project and Environment names. Null when neither has it.
 */
export const placeService = Effect.fn("StorePlaces.placeService")(function* (organizationId: string, qualifiedName: string) {
  const { drizzle } = yield* Database;
  const privateDns = runtimeName(qualifiedName);
  const [place] = yield* drizzle.execute<{ project: string; environment: string; serviceId: string; slug: string }>(sql`
    select p.name as project, e.name as environment,
      coalesce(a.id, s.id) as "serviceId", coalesce(a.slug, s.slug) as slug
    from config_namespace n
      join config_environment e on e.id = n.environment_id
      join config_project p on p.id = e.project_id
      left join lateral (
        select node_id as id, (node::jsonb)->>'slug' as slug from config_applied
        where environment_id = e.id and node_type = 'service' and (node::jsonb)->'config'->>'privateDns' = ${privateDns}
        limit 1
      ) a on true
      left join lateral (
        select service->>'id' as id, service->>'slug' as slug
        from (select intent from config_saved where environment_id = e.id order by revision desc limit 1) latest,
          jsonb_array_elements((latest.intent::jsonb)->'services') service
        where service->'config'->>'privateDns' = ${privateDns}
        limit 1
      ) s on true
    where n.organization_id = ${organizationId} and n.namespace = ${namespaceOf(qualifiedName)}
      and coalesce(a.id, s.id) is not null`, "objects");
  return place ?? null;
});

/** Each Service an Environment last applied, with the node it was applied as and the Cluster Domain that Deployment froze. */
export const appliedServices = Effect.fn("StorePlaces.appliedServices")(function* (organizationId: string, environmentId: string) {
  const { drizzle } = yield* Database;
  return yield* drizzle.execute<{ serviceId: string; node: string; clusterDomain: string | null }>(sql`
    select a.node_id as "serviceId", a.node, d.cluster_domain as "clusterDomain"
    from config_applied a join config_deployment d on d.id = a.deployment_id
    where a.environment_id = ${environmentId} and a.organization_id = ${organizationId} and a.node_type = 'service'
  `, "objects");
});

/** The ids of the Services `deploymentId` applied in the Environment, as a subquery to use in a `where ... in`. */
export const servicesAppliedBy = (environmentId: string, deploymentId: string): SQL => sql`(select node_id from config_applied
  where environment_id = ${environmentId} and deployment_id = ${deploymentId} and node_type = 'service')`;

/** Every Environment that has an applied Service. */
export const environmentsWithServices = Effect.fn("StorePlaces.environmentsWithServices")(function* () {
  const { drizzle } = yield* Database;
  return yield* drizzle.execute<{ organizationId: string; environmentId: string }>(sql`
    select distinct organization_id as "organizationId", environment_id as "environmentId"
    from config_applied where node_type = 'service'
  `, "objects");
});

/** Holds off the Environment's delete until the transaction ends. False when the Organization has no such Environment. */
export const holdEnvironment = Effect.fn("StorePlaces.holdEnvironment")(function* (organizationId: string, environmentId: string) {
  const { drizzle } = yield* Database;
  const [environment] = yield* drizzle.execute<{ id: string }>(sql`
    select id from config_environment where id = ${environmentId} and organization_id = ${organizationId}
    for key share`, "objects");
  return environment !== undefined;
});
