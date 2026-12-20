import { namespaceForPlace } from "@ployz/sdk/config";
import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { getDashboardDestination } from "#/components/shell/dashboard-navigation-model";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

/** Why `project`/`name` can't name an Environment, by the Engine's one Namespace rule, or null. */
export function environmentNameProblem(project: string, name: string): string | null {
  try {
    namespaceForPlace(project, name);
    return null;
  } catch (error) {
    return error instanceof Error ? error.message : "That name can't be an environment's.";
  }
}

/**
 * New environment: an Environment is its Namespace on the Servers, so naming one opens its empty canvas, where the first
 * Service staged there starts it. Nothing is stored until then.
 */
export function CreateEnvironmentDialog({ onOpenChange, organizationSlug, projectSlug, environments }: {
  onOpenChange: (open: boolean) => void;
  organizationSlug: string;
  projectSlug: string;
  environments: readonly string[];
}) {
  const [name, setName] = useState("");
  const [shown, setShown] = useState<string | null>(null);
  const navigate = useNavigate();
  const typed = name.trim();
  const problem = typed === "" ? null
    : environments.includes(typed) ? `${projectSlug} already has ${typed}.` : environmentNameProblem(projectSlug, typed);
  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>New environment</DialogTitle>
        </DialogHeader>
        <form id="new-environment" onSubmit={(event) => {
          event.preventDefault();
          if (typed === "" || problem !== null) return setShown(problem ?? "Name it first.");
          onOpenChange(false);
          void navigate(getDashboardDestination({ kind: "environment", organizationSlug, projectSlug, environmentSlug: typed }, "architecture"));
        }}>
          <Field data-invalid={shown !== null}>
            <FieldLabel htmlFor="environment-name">Name</FieldLabel>
            <Input id="environment-name" className="font-mono" autoFocus value={name} placeholder="staging"
              onChange={(event) => { setName(event.target.value); setShown(null); }} />
            {shown !== null ? <FieldError>{shown}</FieldError> : null}
          </Field>
        </form>
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>Cancel</Button>
          <Button type="submit" form="new-environment">Create environment</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
