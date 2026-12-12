import { useEffect, useRef, useState } from "react";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { FieldGroup } from "#/components/ui/field";
import { type Awaiting, typedSecrets } from "./typed-secrets";
import { TypedSecretFields } from "./typed-secret-fields";

type Asked = { environment: string; awaiting: readonly Awaiting[]; answer: (kept: boolean) => void };

export function TypedSecretsDialog() {
  const [asked, setAsked] = useState<Asked | null>(null);
  const [values, setValues] = useState<ReadonlyMap<string, string>>(new Map());
  const current = useRef<Asked | null>(null);
  useEffect(() => typedSecrets.answerWith((environment, awaiting) => new Promise<boolean>((answer) => {
    current.current?.answer(false);
    current.current = { environment, awaiting, answer };
    setValues(new Map());
    setAsked(current.current);
  })), []);

  function close(kept: boolean) {
    const open = current.current;
    if (open === null) return;
    if (kept) for (const item of open.awaiting) typedSecrets.keep(open.environment, item.service, item.key, values.get(item.input) ?? "");
    current.current = null;
    setValues(new Map());
    setAsked(null);
    open.answer(kept);
  }

  const ready = asked !== null && asked.awaiting.every((item) => (values.get(item.input) ?? "") !== "");
  return (
    <Dialog open={asked !== null} onOpenChange={(open) => { if (!open) close(false); }}>
      <DialogContent>
        <form onSubmit={(event) => { event.preventDefault(); if (ready) close(true); }}>
          <DialogHeader>
            <DialogTitle>Set before deploying</DialogTitle>
          </DialogHeader>
          <FieldGroup className="py-4">
            <TypedSecretFields awaiting={asked?.awaiting ?? []} values={values} onChange={setValues} />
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
