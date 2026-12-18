import { useEffect, useState } from "react";
import { useRouter } from "@tanstack/react-router";
import { toast } from "sonner";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { ENVIRONMENT_RESOURCE_ROUTE_TO } from "#/lib/environment-routes";
import { toErrorMessage } from "#/lib/error-message";
import { projectsQuery, useStoreView } from "#/modules/config-store/store-view.queries";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { problemOf } from "#/modules/passkeys/passkey-statement";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { defaultRestoredTrashName, type EnrichedTrashEntry, restoreTrashBound, trashEntryTitle } from "./trash-owner";
import { useEnvironmentTakenVolumes, useTrashRestoreInto } from "./trash.queries";

const EMPTY_TAKEN: ReadonlySet<string> = new Set();
type NamedEnvironment = { readonly project: string; readonly environment: string };

export function RestoreTrashIntoDialog({
  organizationSlug,
  target,
  onClose,
}: {
  organizationSlug: string;
  target: EnrichedTrashEntry;
  onClose: () => void;
}) {
  const router = useRouter();
  const listed = useStoreView(organizationSlug, projectsQuery());
  const places = listed.ok
    ? listed.value.projects.flatMap((project) =>
      project.environments.map((environment) => ({
        key: `${project.name}/${environment}`,
        ref: { project: project.name, environment } satisfies NamedEnvironment,
        label: `${project.name} / ${environment}`,
      })),
    )
    : [];

  const { owner } = target;
  const initialEnvironment = owner.kind === "live_environment"
    ? places.find((place) => place.ref.project === owner.project && place.ref.environment === owner.environment)?.ref ?? null
    : null;

  const [environment, setEnvironment] = useState<NamedEnvironment | null>(initialEnvironment);
  const takenQuery = useEnvironmentTakenVolumes(organizationSlug, environment);
  const taken = takenQuery.data ?? EMPTY_TAKEN;

  const [userEdited, setUserEdited] = useState(false);
  const [name, setName] = useState(() => defaultRestoredTrashName(target.entry, target.owner, EMPTY_TAKEN));
  const [pending, setPending] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);

  useEffect(() => {
    if (!userEdited) {
      setName(defaultRestoredTrashName(target.entry, target.owner, taken));
    }
  }, [target.entry, target.owner, taken, userEdited]);

  const restore = useTrashRestoreInto(organizationSlug);
  const trimmed = name.trim();
  const clash = environment !== null && taken.has(trimmed) ? `A volume here is already named ${trimmed}.` : null;
  const ready = environment !== null && trimmed.length > 0 && clash === null && !takenQuery.isPending;

  const { title, isMachineName } = trashEntryTitle(target.entry, target.owner);
  const selectedKey = environment === null ? null : `${environment.project}/${environment.environment}`;

  function submit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!ready || environment === null || pending) return;
    setPending(true);
    setProblem(null);
    restore({
      environment,
      name: trimmed,
      trashId: target.entry.id,
      machine: target.server.id,
      sourceName: target.entry.name,
      bound: restoreTrashBound(target.entry),
      trashedAtSeconds: target.entry.trashed_at,
    })
      .then(
        (volume) => {
          toast(`Restored ${volume.name} in ${environment.project} / ${environment.environment}`, {
            action: {
              label: "Open",
              onClick: () =>
                void router.navigate({
                  to: ENVIRONMENT_RESOURCE_ROUTE_TO,
                  params: {
                    organizationSlug,
                    projectSlug: environment.project,
                    environmentSlug: environment.environment,
                    resourceId: volume.id,
                  },
                }),
            },
          });
          onClose();
        },
        (failed: Error) => {
          const next = problemOf(failed, (error) => toErrorMessage(error, "Your servers didn't answer."));
          if (next.cancelled !== true) setProblem(next);
        },
      )
      .finally(() => setPending(false));
  }

  return (
    <Dialog open onOpenChange={(open) => { if (!open && !pending) onClose(); }}>
      <DialogContent>
        <form onSubmit={submit}>
          <DialogHeader>
            <DialogTitle>{isMachineName ? "Restore volume" : `Restore ${title}`}</DialogTitle>
            <DialogDescription>
              {isMachineName ? (
                <>
                  Creates a new volume on {target.server.name} from <span className="font-mono break-all">{title}</span>. Nothing mounts it until you attach it and deploy.
                </>
              ) : (
                `Creates a new volume on ${target.server.name} with this data. Nothing mounts it until you attach it and deploy.`
              )}
            </DialogDescription>
          </DialogHeader>
          <FieldGroup className="py-4">
            <Field>
              <FieldLabel htmlFor="restore-trash-environment">Environment</FieldLabel>
              <Select
                value={selectedKey}
                disabled={places.length === 0 || pending}
                onValueChange={(next) => {
                  setEnvironment(places.find((place) => place.key === next)?.ref ?? null);
                  setProblem(null);
                }}
              >
                <SelectTrigger id="restore-trash-environment" aria-label="Environment">
                  <SelectValue placeholder="Pick an environment">
                    {places.find((place) => place.key === selectedKey)?.label}
                  </SelectValue>
                </SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    {places.map((place) => (
                      <SelectItem key={place.key} value={place.key} label={place.label}>
                        {place.label}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                </SelectContent>
              </Select>
              {places.length === 0 ? (
                <FieldDescription>No projects yet. Create a project first, then restore this volume into it.</FieldDescription>
              ) : null}
            </Field>
            <Field data-invalid={clash === null ? undefined : true}>
              <FieldLabel htmlFor="restore-trash-name">Name</FieldLabel>
              <Input
                id="restore-trash-name"
                required
                disabled={pending}
                value={name}
                aria-invalid={clash === null ? undefined : true}
                onChange={(event) => {
                  setUserEdited(true);
                  setName(event.target.value);
                }}
              />
              {clash === null ? null : <FieldError>{clash}</FieldError>}
            </Field>
            {problem === null ? null : <ProblemAlert problem={problem} organizationSlug={organizationSlug} from="trash" />}
          </FieldGroup>
          <DialogFooter>
            <Button type="button" variant="outline" disabled={pending} onClick={onClose}>Cancel</Button>
            <Button type="submit" disabled={!ready || pending}>
              {pending ? <Spinner data-icon="inline-start" /> : null}
              Restore
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
