import { useState } from "react";
import { toast } from "sonner";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Spinner } from "#/components/ui/spinner";
import { useAddBucket } from "./backups.queries";
import type { BucketInput } from "./bucket-approval";

const EMPTY: BucketInput = { url: "", region: "auto", accessKeyId: "", secretAccessKey: "" };

export function AddBucketDialog({ organizationSlug, replacing, open, onOpenChange }: {
  organizationSlug: string;
  replacing: boolean;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const add = useAddBucket(organizationSlug);
  const [fields, setFields] = useState(EMPTY);
  const ready = fields.url.trim() !== "" && fields.accessKeyId.trim() !== "" && fields.secretAccessKey.trim() !== "";
  const set = (key: keyof BucketInput) => (event: React.ChangeEvent<HTMLInputElement>) => setFields({ ...fields, [key]: event.target.value });

  function close(next: boolean) {
    if (add.isPending) return;
    if (!next) {
      setFields(EMPTY);
      add.reset();
    }
    onOpenChange(next);
  }

  function submit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!ready) return;
    add.mutate(fields, {
      onSuccess: () => {
        toast(replacing ? "Bucket replaced" : "Bucket added");
        setFields(EMPTY);
        onOpenChange(false);
      },
    });
  }

  return <Dialog open={open} onOpenChange={close}>
    <DialogContent>
      <form onSubmit={submit}>
        <DialogHeader>
          <DialogTitle>{replacing ? "Replace bucket" : "Add bucket"}</DialogTitle>
          <DialogDescription>Your servers encrypt every backup before it leaves them.</DialogDescription>
        </DialogHeader>
        <FieldGroup className="py-4">
          <Field>
            <FieldLabel htmlFor="bucket-url">Bucket URL</FieldLabel>
            <Input id="bucket-url" required placeholder="https://<account>.r2.cloudflarestorage.com/backups" value={fields.url} onChange={set("url")} />
          </Field>
          <Field>
            <FieldLabel htmlFor="bucket-region">Region</FieldLabel>
            <Input id="bucket-region" value={fields.region} onChange={set("region")} />
          </Field>
          <Field>
            <FieldLabel htmlFor="bucket-key-id">Access key ID</FieldLabel>
            <Input id="bucket-key-id" required autoComplete="off" value={fields.accessKeyId} onChange={set("accessKeyId")} />
          </Field>
          <Field>
            <FieldLabel htmlFor="bucket-secret">Secret access key</FieldLabel>
            <Input id="bucket-secret" type="password" required autoComplete="new-password" value={fields.secretAccessKey} onChange={set("secretAccessKey")} />
            <FieldDescription>Read, write and delete in this bucket only.</FieldDescription>
          </Field>
          {add.isError ? <FieldError>{add.error.message}</FieldError> : null}
        </FieldGroup>
        <DialogFooter>
          <Button type="button" variant="outline" disabled={add.isPending} onClick={() => close(false)}>Cancel</Button>
          <Button type="submit" disabled={!ready || add.isPending}>{add.isPending ? <Spinner data-icon="inline-start" /> : null}Save</Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>;
}
