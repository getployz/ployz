import { useState } from "react";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Field, FieldContent, FieldDescription, FieldLabel, FieldLegend, FieldSet, FieldTitle } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { RadioGroupItem, RadioGroup } from "#/components/ui/radio-group";
import { Switch } from "#/components/ui/switch";
import { Textarea } from "#/components/ui/textarea";
import { type Ingress, type Login, type LoginDraft, type PathsKind, loginDraft, withLogin } from "../domain-login";

const KINDS: ReadonlyArray<{ kind: PathsKind; title: string }> = [
  { kind: "all", title: "Every path" },
  { kind: "open", title: "Every path except…" },
  { kind: "only", title: "Only…" },
];

/** A domain's Ployz login: on or off, and which paths it covers and what it tells the app. */
export function DomainLogin({ entry, disabled, onChange, onOptions }: {
  entry: Ingress;
  disabled: boolean;
  onChange: (next: Ingress) => void;
  /** Save the login options the person set in the form. */
  onOptions: (draft: LoginDraft) => void;
}) {
  const login = entry.mode === "ingress_login" ? entry.login : null;
  const id = `login-${entry.hostname}`;
  return (
    <div className="flex flex-col gap-2 pl-2">
      <Field orientation="horizontal">
        <Switch id={id} aria-label={`Require Ployz login on ${entry.hostname}`} checked={login !== null} disabled={disabled} onCheckedChange={(on) => onChange(withLogin(entry, on ? {} : null))} />
        <FieldLabel htmlFor={id}>Require Ployz login</FieldLabel>
      </Field>
      {login === null ? null : (
        <Collapsible className="flex flex-col gap-2">
          <CollapsibleTrigger render={<Button variant="link" size="sm" className="self-start" aria-label={`Login options for ${entry.hostname}`} />}>Login options</CollapsibleTrigger>
          <CollapsibleContent>
            <LoginOptions key={JSON.stringify(login)} id={id} login={login} disabled={disabled} onSave={onOptions} />
          </CollapsibleContent>
        </Collapsible>
      )}
    </div>
  );
}

function LoginOptions({ id, login, disabled, onSave }: { id: string; login: Login; disabled: boolean; onSave: (draft: LoginDraft) => void }) {
  const [draft, setDraft] = useState<LoginDraft>(() => loginDraft(login));
  const set = (change: Partial<LoginDraft>) => setDraft((was) => ({ ...was, ...change }));
  return (
    <form className="flex flex-col gap-3" onSubmit={(event) => { event.preventDefault(); onSave(draft); }}>
      <FieldSet>
        <FieldLegend variant="label">Paths</FieldLegend>
        <RadioGroup value={draft.kind} onValueChange={(next) => { const kind = KINDS.find((one) => one.kind === next)?.kind; if (kind !== undefined) set({ kind }); }}>
          {KINDS.map(({ kind, title }) => (
            <Field key={kind} orientation="horizontal">
              <RadioGroupItem id={`${id}-${kind}`} value={kind} disabled={disabled} />
              <FieldLabel htmlFor={`${id}-${kind}`}><FieldTitle>{title}</FieldTitle></FieldLabel>
            </Field>
          ))}
        </RadioGroup>
      </FieldSet>
      {draft.kind === "all" ? null : (
        <Field>
          <FieldLabel htmlFor={`${id}-paths`}>{draft.kind === "open" ? "Open to everyone" : "Behind the login"}</FieldLabel>
          <Textarea id={`${id}-paths`} className="font-mono" placeholder={"/api/health\n/webhook/*"} value={draft.paths} disabled={disabled}
            onChange={(event) => set({ paths: event.target.value })} />
          <FieldDescription>One path per line, up to 32. End one with /* to cover everything under it.</FieldDescription>
        </Field>
      )}
      <Field>
        <FieldLabel htmlFor={`${id}-header`}>Send who signed in as</FieldLabel>
        <FieldContent>
          <Input id={`${id}-header`} className="font-mono" placeholder="X-WEBAUTH-USER" value={draft.header} disabled={disabled}
            onChange={(event) => set({ header: event.target.value })} />
          <FieldDescription>A header your app reads to know who it is. Leave it empty to send nothing.</FieldDescription>
        </FieldContent>
      </Field>
      <Button type="submit" variant="outline" size="sm" className="self-end" disabled={disabled}>Save login options</Button>
    </form>
  );
}
