import { useState } from "react";
import { useMutation } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { toast } from "sonner";
import { useStillHere } from "#/hooks/use-still-here";
import { getDashboardDestination } from "#/components/shell/dashboard-navigation-model";
import { Button } from "#/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
  FieldTitle,
} from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { listNames, plural } from "#/lib/plural";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { dnsLabelError } from "#/modules/config-store/store-services";
import { useNewEnvironmentRegion } from "#/modules/machines/server-regions.hooks";
import { type ConfigCommand, type NotSetVariable } from "#/modules/config-store/store-view-types";

/** What a Copy says it left behind: its secrets arrive Not set, by name. */
function copiedToast(notSet: readonly NotSetVariable[]) {
  const keys = [...new Set(notSet.map((variable) => variable.key))];
  return {
    title: "Staged, not deployed",
    description: keys.length === 0 ? undefined
      : `${plural(keys.length, "secret")} ${keys.length === 1 ? "is" : "are"} Not set: ${listNames(keys)}.`,
  };
}

/**
 * New environment: a Copy of one of the Project's Environments (`environments`, `from` picked first), staged to review
 * and deploy, or an Empty one. Either opens its canvas.
 */
export function CreateEnvironmentDialog({
  onOpenChange,
  organizationSlug,
  projectSlug,
  environments,
  from: initialFrom,
}: {
  onOpenChange: (open: boolean) => void;
  organizationSlug: string;
  projectSlug: string;
  environments: readonly string[];
  from: string | null;
}) {
  const [name, setName] = useState("");
  const [from, setFrom] = useState(initialFrom ?? environments[0] ?? null);
  const [mode, setMode] = useState<"copy" | "empty">(from === null ? "empty" : "copy");
  const markHere = useStillHere();
  const navigate = useNavigate();
  const writer = useStoreWriter(organizationSlug);
  // An Empty one runs where the Cluster's first Server is; a Copy takes its source's region.
  const { settled, resolveRegion } = useNewEnvironmentRegion(organizationSlug);
  const copyFrom = mode === "copy" ? from : null;
  const ready = copyFrom !== null || settled;
  const mutation = useMutation({
    mutationFn: async (input: {
      organizationSlug: string;
      projectSlug: string;
      name: string;
      from: string | null;
      stillHere: () => boolean;
    }) => {
      const invalid = dnsLabelError(input.name);
      if (invalid) throw new Error(invalid);
      // The Store names it as typed, or says why not in the form.
      const create = { command: "create_environment", id: crypto.randomUUID(), project: input.projectSlug, name: input.name } as const;
      const region = input.from === null ? await resolveRegion() : null;
      const command: ConfigCommand = input.from !== null ? { ...create, from: input.from }
        : region === null ? create : { ...create, region };
      const written = await writer.commit(command, ["invalid_argument", "conflict", "not_found"]);
      return { environmentSlug: input.name, notSet: written.written === "environment" && written.copied_from !== undefined ? written.not_set ?? [] : null };
    },
    onSuccess: async ({ environmentSlug, notSet }, input) => {
      // A completed creation still belongs to its original scope after navigation.
      if (!input.stillHere()) return;
      onOpenChange(false);
      if (notSet !== null) {
        const { title, description } = copiedToast(notSet);
        toast.success(title, { description });
      }
      await navigate(
        getDashboardDestination(
          {
            kind: "environment",
            organizationSlug: input.organizationSlug,
            projectSlug: input.projectSlug,
            environmentSlug,
          },
          "architecture",
        ),
      );
    },
  });

  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>New environment</DialogTitle>
        </DialogHeader>
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (name.trim() && ready && !mutation.isPending)
              mutation.mutate({
                organizationSlug,
                projectSlug,
                name: name.trim(),
                from: copyFrom,
                stillHere: markHere(),
              });
          }}
        >
          <FieldGroup>
            <Field>
              <FieldLabel htmlFor="env-name">Name</FieldLabel>
              <Input
                id="env-name"
                placeholder="staging"
                value={name}
                onChange={(event) => setName(event.target.value)}
                autoFocus
              />
            </Field>
            <RadioGroup aria-label="Start from" value={mode} onValueChange={(value) => setMode(value === "empty" ? "empty" : "copy")}>
              {from !== null ? (
                <FieldLabel htmlFor="env-copy">
                  <Field orientation="horizontal">
                    <RadioGroupItem value="copy" id="env-copy" />
                    <FieldContent>
                      <FieldTitle>Copy from</FieldTitle>
                      <FieldDescription>Staged to review and deploy. Secrets arrive Not set.</FieldDescription>
                      <Select value={from} onValueChange={(next) => { if (next) { setFrom(next); setMode("copy"); } }}>
                        <SelectTrigger className="mt-2 w-full" aria-label="Environment to copy">
                          <SelectValue>{from}</SelectValue>
                        </SelectTrigger>
                        <SelectContent>
                          <SelectGroup>
                            {environments.map((environment) => (
                              <SelectItem key={environment} value={environment} label={environment}>{environment}</SelectItem>
                            ))}
                          </SelectGroup>
                        </SelectContent>
                      </Select>
                    </FieldContent>
                  </Field>
                </FieldLabel>
              ) : null}
              <FieldLabel htmlFor="env-empty">
                <Field orientation="horizontal">
                  <RadioGroupItem value="empty" id="env-empty" />
                  <FieldContent>
                    <FieldTitle>Empty</FieldTitle>
                    <FieldDescription>No services or variables.</FieldDescription>
                  </FieldContent>
                </Field>
              </FieldLabel>
            </RadioGroup>
            {mutation.isError && (
              <FieldError>{mutation.error.message}</FieldError>
            )}
          </FieldGroup>
          <DialogFooter className="mt-4">
            <DialogClose render={<Button variant="outline" />}>
              Cancel
            </DialogClose>
            <Button type="submit" disabled={!name.trim() || !ready || mutation.isPending}>
              {mutation.isPending && <Spinner data-icon="inline-start" />}
              Create environment
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
