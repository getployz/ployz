import { useState } from "react";
import { toast } from "sonner";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldError, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Spinner } from "#/components/ui/spinner";
import type { Fleet } from "#/modules/live-cluster/live-cluster";
import { useSaveLogin } from "./registry-logins.queries";
import { type LoginInput, RegistryUnknown, unknownRegistry } from "./save-login";

/** Mounted only while open, so what was typed goes when it closes. */
export function AddLoginDialog({ organizationSlug, fleet, onClose }: { organizationSlug: string; fleet: Fleet; onClose: () => void }) {
  const save = useSaveLogin(organizationSlug, fleet);
  const [fields, setFields] = useState<LoginInput>({ registry: "", username: "", token: "", notOnPloyz: false });
  const [unknown, setUnknown] = useState<{ readonly typed: string; readonly host: string } | null>(null);
  const asks = unknown !== null && unknown.typed === fields.registry ? unknown.host : null;
  const set = (key: "username" | "token") => (event: React.ChangeEvent<HTMLInputElement>) => setFields({ ...fields, [key]: event.target.value });
  const ready = [fields.registry, fields.username, fields.token].every((field) => field.trim() !== "") && (asks === null || fields.notOnPloyz);

  function check() {
    const typed = fields.registry;
    if (typed.trim() === "") return;
    unknownRegistry(typed).then((host) => setUnknown(host === null ? null : { typed, host }), () => setUnknown(null));
  }

  function submit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!ready || save.isPending) return;
    save.mutate(fields, {
      onSuccess: () => {
        toast("Login saved");
        onClose();
      },
      onError: (error) => {
        if (error instanceof RegistryUnknown) setUnknown({ typed: fields.registry, host: error.host });
      },
    });
  }

  return <Dialog open onOpenChange={(open) => { if (!open && !save.isPending) onClose(); }}>
    <DialogContent>
      <form onSubmit={submit}>
        <DialogHeader>
          <DialogTitle>Add login</DialogTitle>
        </DialogHeader>
        <FieldGroup className="py-4">
          <Field>
            <FieldLabel htmlFor="login-registry">Registry</FieldLabel>
            <Input id="login-registry" required placeholder="ghcr.io" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={fields.registry}
              onChange={(event) => setFields({ ...fields, registry: event.target.value, notOnPloyz: false })} onBlur={check} />
          </Field>
          <Field>
            <FieldLabel htmlFor="login-username">Username</FieldLabel>
            <Input id="login-username" required autoComplete="off" autoCapitalize="none" autoCorrect="off" spellCheck={false} className="ph-no-capture" value={fields.username} onChange={set("username")} />
          </Field>
          <Field>
            <FieldLabel htmlFor="login-token">Token</FieldLabel>
            <Input id="login-token" type="password" required autoComplete="new-password" className="ph-no-capture" value={fields.token} onChange={set("token")} />
          </Field>
          {asks === null ? null : <Field orientation="horizontal">
            <Checkbox id="login-not-on-ployz" checked={fields.notOnPloyz} onCheckedChange={(checked) => setFields({ ...fields, notOnPloyz: checked })} />
            <FieldLabel htmlFor="login-not-on-ployz">{asks} and its sign-in don't run on Ployz</FieldLabel>
          </Field>}
          {save.isError && !(save.error instanceof RegistryUnknown) ? <FieldError>{save.error.message}</FieldError> : null}
        </FieldGroup>
        <DialogFooter>
          <Button type="button" variant="outline" disabled={save.isPending} onClick={onClose}>Cancel</Button>
          <Button type="submit" disabled={!ready || save.isPending}>{save.isPending ? <Spinner data-icon="inline-start" /> : null}Save</Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>;
}
