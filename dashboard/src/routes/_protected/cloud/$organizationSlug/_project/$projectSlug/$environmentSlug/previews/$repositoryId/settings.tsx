import { createFileRoute, redirect } from "@tanstack/react-router";
import { Schema } from "effect";
import { PREVIEW_SETTINGS_ROUTE_TO } from "#/lib/environment-routes";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/previews/$repositoryId/settings")({
  validateSearch: Schema.toStandardSchemaV1(Schema.Struct({ edit: Schema.optional(Schema.Boolean) })),
  beforeLoad: ({ params: { repositoryId, ...params }, search }) => {
    throw redirect({ to: PREVIEW_SETTINGS_ROUTE_TO, params, search: { previews: Number(repositoryId), edit: search.edit }, replace: true });
  },
});
