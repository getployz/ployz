import { createFileRoute, redirect } from "@tanstack/react-router";
import { Schema } from "effect";
import { neverRenders } from "#/routes/-never-renders";

export const Route = createFileRoute("/_protected/new")({
  validateSearch: Schema.toStandardSchemaV1(Schema.Struct({ template: Schema.optional(Schema.String) })),
  beforeLoad: ({ context, search }) => {
    const slug = context.session.session.activeOrganizationSlug;
    if (!slug) throw redirect({ to: "/cloud", replace: true });
    throw redirect({ to: "/cloud/$organizationSlug/new", params: { organizationSlug: slug }, search, replace: true });
  },
  component: neverRenders,
});
