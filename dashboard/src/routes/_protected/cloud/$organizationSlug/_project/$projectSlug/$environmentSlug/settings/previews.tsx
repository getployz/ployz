import { createFileRoute, redirect } from "@tanstack/react-router";
import { Effect, Option, Schema } from "effect";
import { PREVIEW_SETTINGS_ROUTE_TO } from "#/lib/environment-routes";
import { requireDefaultPreviewRepository } from "#/modules/previews/previews.route-data";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/settings/previews")({
  validateSearch: Schema.toStandardSchemaV1(Schema.Struct({
    repositoryId: Schema.optional(Schema.Number.pipe(Schema.catchDecoding(() => Effect.succeed(Option.none())))),
    edit: Schema.optional(Schema.Boolean),
  })),
  loaderDeps: ({ search }) => search,
  loader: async ({ params, context, deps }) => {
    const repositoryId = deps.repositoryId ?? (await requireDefaultPreviewRepository(context, params))?.repositoryId;
    throw redirect({ to: PREVIEW_SETTINGS_ROUTE_TO, params, search: { previews: repositoryId, edit: deps.edit }, replace: true });
  },
});
