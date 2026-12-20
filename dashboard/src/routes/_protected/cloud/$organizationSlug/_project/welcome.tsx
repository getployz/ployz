import { createFileRoute, redirect } from "@tanstack/react-router";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_project/welcome")({
  // A new Organization starts at its first Project.
  beforeLoad: ({ params }) => {
    throw redirect({ to: "/cloud/$organizationSlug/new", params, replace: true });
  },
});
