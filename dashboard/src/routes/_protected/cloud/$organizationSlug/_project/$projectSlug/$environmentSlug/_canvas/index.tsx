import { createFileRoute } from "@tanstack/react-router";
import { Effect, Option, Schema } from "effect";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/",
)({
  validateSearch: Schema.toStandardSchemaV1(Schema.Struct({
    details: Schema.optional(Schema.Boolean.pipe(Schema.catchDecoding(() => Effect.succeed(Option.none())))),
  })),
  component: RouteComponent,
});

function RouteComponent() {
  return null;
}
