import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { DashboardPage } from "#/components/dashboard-page";
import { environmentNameProblem } from "#/components/shell/create-environment-dialog";
import { getDashboardDestination } from "#/components/shell/dashboard-navigation-model";
import { Button } from "#/components/ui/button";
import { Field, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/new",
)({
  staticData: { section: "projects" },
  component: RouteComponent,
});

/** A new Project is a name: it exists once a Service runs in one of its Environments, so this opens its empty canvas. */
function RouteComponent() {
  const { organizationSlug } = Route.useParams();
  const navigate = useNavigate();
  const [project, setProject] = useState("");
  const [shown, setShown] = useState<string | null>(null);
  const typed = project.trim();
  return (
    <DashboardPage width="content" title="New project">
      <form className="flex max-w-md flex-col gap-4" onSubmit={(event) => {
        event.preventDefault();
        const problem = typed === "" ? "Name it first." : environmentNameProblem(typed, "production");
        if (problem !== null) return setShown(problem);
        void navigate(getDashboardDestination({ kind: "environment", organizationSlug, projectSlug: typed, environmentSlug: "production" }, "architecture"));
      }}>
        <Field data-invalid={shown !== null}>
          <FieldLabel htmlFor="project-name">Name</FieldLabel>
          <Input id="project-name" className="font-mono" autoFocus value={project} placeholder="shop"
            onChange={(event) => { setProject(event.target.value); setShown(null); }} />
          {shown !== null ? <FieldError>{shown}</FieldError> : null}
        </Field>
        <div><Button type="submit">Create project</Button></div>
      </form>
    </DashboardPage>
  );
}
