import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { type Awaiting, typedSecrets } from "./typed-secrets";

/** One password field per template input, keyed in `values` by input. */
export function TypedSecretFields({ awaiting, values, onChange }: {
  awaiting: readonly Awaiting[];
  values: ReadonlyMap<string, string>;
  onChange: (values: ReadonlyMap<string, string>) => void;
}) {
  return typedSecrets.byInput(awaiting).map((items) => {
    const [first] = items;
    if (first === undefined) return null;
    const id = `typed-${first.input}`;
    return (
      <Field key={first.input}>
        <FieldLabel htmlFor={id} className="font-mono">{first.key}</FieldLabel>
        <Input id={id} type="password" autoComplete="new-password" value={values.get(first.input) ?? ""}
          onChange={(event) => onChange(new Map(values).set(first.input, event.target.value))} />
      </Field>
    );
  });
}
