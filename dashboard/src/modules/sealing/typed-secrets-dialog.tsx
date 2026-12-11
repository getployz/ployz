import { useEffect, useRef, useState } from "react";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { type Awaiting, typedSecrets } from "./typed-secrets";

type Asked = { environment: string; awaiting: readonly Awaiting[]; answer: (kept: boolean) => void };

const nameOf = ({ service, key }: Awaiting) => `${service}.${key}`;

/** The one place this tab asks for a secret a Deploy needs that nobody has typed yet. */
export function TypedSecretsDialog() {
  const [asked, setAsked] = useState<Asked | null>(null);
  const [values, setValues] = useState<Record<string, string>>({});
  const current = useRef<Asked | null>(null);
  useEffect(() => typedSecrets.answerWith((environment, awaiting) => new Promise<boolean>((answer) => {
    current.current?.answer(false);
    current.current = { environment, awaiting, answer };
    setValues({});
    setAsked(current.current);
  })), []);

  function close(kept: boolean) {
    const open = current.current;
    if (open === null) return;
    if (kept) for (const secret of open.awaiting) typedSecrets.keep(open.environment, secret.service, secret.key, values[nameOf(secret)] ?? "");
    current.current = null;
    setValues({});
    setAsked(null);
    open.answer(kept);
  }

  const ready = asked !== null && asked.awaiting.every((secret) => (values[nameOf(secret)] ?? "") !== "");
  return (
    <Dialog open={asked !== null} onOpenChange={(open) => { if (!open) close(false); }}>
      <DialogContent>
        <form onSubmit={(event) => { event.preventDefault(); if (ready) close(true); }}>
          <DialogHeader>
            <DialogTitle>Set before deploying</DialogTitle>
          </DialogHeader>
          <FieldGroup className="py-4">
            {asked?.awaiting.map((secret) => (
              <Field key={nameOf(secret)}>
                <FieldLabel htmlFor={`typed-${nameOf(secret)}`} className="font-mono">{nameOf(secret)}</FieldLabel>
                <Input id={`typed-${nameOf(secret)}`} type="password" autoComplete="new-password" value={values[nameOf(secret)] ?? ""}
                  onChange={(event) => setValues((prev) => ({ ...prev, [nameOf(secret)]: event.target.value }))} />
              </Field>
            ))}
          </FieldGroup>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => close(false)}>Cancel</Button>
            <Button type="submit" disabled={!ready}>Deploy</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
