import { useState } from "react";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { toErrorMessage } from "#/lib/error-message";
import { useStaging } from "../live-cluster-provider";
import { newService, SERVICE_NAME } from "../settings-values";

/** A new Service from an image, staged in the inbox until a Deploy starts it, as `ployz service add` stages one. */
export function AddService({ namespace, taken }: { namespace: string; taken: ReadonlySet<string> }) {
  const { stage } = useStaging(namespace);
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [image, setImage] = useState("");
  const [problem, setProblem] = useState<string | null>(null);
  const submit = () => {
    const typed = name.trim();
    if (!SERVICE_NAME.test(typed)) return setProblem("A name is lowercase letters, digits and hyphens, starting with a letter.");
    if (taken.has(typed)) return setProblem(`${typed} is already a service here.`);
    const spec = newService(typed, image.trim());
    if (!spec.ok) return setProblem(spec.why);
    stage.mutate([{ put_new: { spec: spec.value } }], { onSuccess: () => { setOpen(false); setName(""); setImage(""); } });
  };
  return (
    <>
      <Button variant="outline" size="sm" onClick={() => setOpen(true)}>Add service</Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Add service</DialogTitle>
          </DialogHeader>
          <form id="add-service" className="flex flex-col gap-4" onSubmit={(event) => { event.preventDefault(); submit(); }}>
            <Field>
              <FieldLabel htmlFor="service-name">Name</FieldLabel>
              <Input id="service-name" className="font-mono" autoFocus value={name} placeholder="web" onChange={(event) => { setName(event.target.value); setProblem(null); }} />
            </Field>
            <Field data-invalid={problem !== null}>
              <FieldLabel htmlFor="service-image">Image</FieldLabel>
              <Input id="service-image" className="font-mono" value={image} placeholder="nginx:1.29-alpine" onChange={(event) => { setImage(event.target.value); setProblem(null); }} />
              {problem !== null ? <FieldError>{problem}</FieldError> : null}
              {stage.isError ? <FieldError>{toErrorMessage(stage.error, "It wasn't staged.")}</FieldError> : null}
            </Field>
          </form>
          <DialogFooter>
            <Button variant="outline" onClick={() => setOpen(false)}>Cancel</Button>
            <Button type="submit" form="add-service" disabled={stage.isPending}>Stage service</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
