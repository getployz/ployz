import { Field, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { type Awaiting, typedSecrets } from "./typed-secrets";

export function TypedSecretFields({ awaiting, values, onChange }: {
  awaiting: readonly Awaiting[];
  values: ReadonlyMap<string, string>;
  onChange: (values: ReadonlyMap<string, string>) => void;
}) {
  return typedSecrets.byInput(awaiting).map((items) => {
    const [first] = items;
    if (first === undefined) return null;
    const id = `typed-${first.input}`;
    const value = values.get(first.input) ?? "";
    const broken = typedSecrets.broken(first, value);
    return (
      <Field key={first.input} data-invalid={broken !== null || undefined}>
        <FieldLabel htmlFor={id} className="font-mono">{first.key}</FieldLabel>
        <Input id={id} type="password" autoComplete="new-password" value={value} aria-invalid={broken !== null || undefined}
          onChange={(event) => onChange(new Map(values).set(first.input, event.target.value))} />
        {broken !== null ? <FieldError>{broken}</FieldError> : null}
      </Field>
    );
  });
}
