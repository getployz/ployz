export const ENVIRONMENT_ROUTE_FROM =
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug";

export type EnvironmentRouteParams = { organizationSlug: string; projectSlug: string; environmentSlug: string };

export const ENVIRONMENT_INDEX_ROUTE_TO =
  "/cloud/$organizationSlug/$projectSlug/$environmentSlug";

export const ENVIRONMENT_SERVICE_ROUTE_TO =
  "/cloud/$organizationSlug/$projectSlug/$environmentSlug/services/$serviceId";

export const ENVIRONMENT_RESOURCE_ROUTE_TO =
  "/cloud/$organizationSlug/$projectSlug/$environmentSlug/resources/$resourceId";

