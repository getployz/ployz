import { Schema, SchemaGetter } from "effect";
import { Button } from "#/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import { FieldGroup } from "#/components/ui/field";
import {
  appFormOptions,
  showErrorsAfterBlurOrSubmit,
  useAppForm,
  validateOnChangeOrBlur,
} from "#/form";
import { parseServiceSetting, type ServiceManagedHostname } from "@ployz/sdk/config";
import { strictParseOptions } from "#/lib/schema";
import type { ServiceRouteLogin } from "@ployz/sdk";
import { domainPortSchema } from "./domain-port";
import { DomainLoginFields, useDomainLogin, type LoginChange, type LoginSource } from "./domain-login";

/** A field core admits: Effect owns the form's envelope, Rust the rule and its message. */
function coreSetting<T>(parse: <Input>(value: Input) => T) {
  /** Why core refuses `value`, in its words, or undefined when it admits it. */
  const refusal = <Input,>(value: Input) => {
    try { parse(value); return undefined; } catch (cause) { return cause instanceof Error ? cause.message : "Invalid domain"; }
  };
  // The input side lets anything through to the check, so a refusal shows core's reason, not the declaration's
  // generic "Expected <Declaration>".
  const input = Schema.declare<T>((_value): _value is T => true).check(Schema.makeFilter((value) => refusal(value)));
  return input.pipe(Schema.decodeTo(Schema.declare<T>((value): value is T => refusal(value) === undefined), {
    decode: SchemaGetter.transform((value) => parse(value)),
    encode: SchemaGetter.transform((value) => value),
  }));
}
const serviceManagedHostnamePrefixSchema = coreSetting((value) => parseServiceSetting("managedHostnamePrefix", value));
const serviceManagedHostnameSchema = coreSetting((value) => parseServiceSetting("managedHostnameValue", value));

type ManagedDomainMode =
  | { mode?: "edit"; login?: ServiceRouteLogin | null }
  | { mode: "generate"; login?: never; loginFrom?: LoginSource | null };

export function ManagedDomainDialog({
  choosePrefix: asked,
  managed,
  clusterDomain,
  takenPrefixes,
  defaultTargetPort,
  onClose,
  onSubmit,
  ...editing
}: ManagedDomainMode & {
  /** Whether the subdomain is asked for: always when editing, and when generating another. */
  choosePrefix?: boolean;
  managed: ServiceManagedHostname;
  clusterDomain: string | null;
  takenPrefixes: string[];
  defaultTargetPort: number | null;
  onClose: () => void;
  onSubmit: (next: ServiceManagedHostname, login: LoginChange) => void;
}) {
  const mode = editing.mode ?? "edit";
  const choosePrefix = asked ?? mode === "edit";
  const loginFrom = editing.mode === "generate" ? editing.loginFrom ?? null : null;
  const loginState = useDomainLogin(editing.login ?? null, loginFrom);
  const taken = new Set(takenPrefixes);
  const schema = Schema.toStandardSchemaV1(
    Schema.Struct({
      prefix: serviceManagedHostnamePrefixSchema.check(
        Schema.makeFilter<string>((value) =>
          taken.has(value) ? "This subdomain is already in use." : undefined
        )
      ),
      port: domainPortSchema,
    }).pipe(
      Schema.decodeTo(serviceManagedHostnameSchema, {
        decode: SchemaGetter.transform(({ prefix, port }) => ({
          prefix,
          targetPort: port,
        })),
        encode: SchemaGetter.transform(({ prefix, targetPort }) => ({
          prefix,
          port: targetPort,
        })),
      })
    ),
    { parseOptions: strictParseOptions }
  );
  const form = useAppForm({
    ...appFormOptions.strictSchema({
      defaultValues: {
        prefix: managed.prefix,
        port: managed.targetPort === null ? "" : String(managed.targetPort),
      },
      errorVisibility: showErrorsAfterBlurOrSubmit,
      validators: [validateOnChangeOrBlur(schema)],
    }),
    onSubmit: ({ schemaOutputs }) => {
      loginState.check();
      if (loginState.login === null) return;
      onSubmit(schemaOutputs[0], loginState.login);
      onClose();
    },
  });
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent>
        <form.AppForm>
          <form.Form className="flex flex-col gap-4">
            <DialogHeader>
              <DialogTitle>
                {mode === "generate"
                  ? "Generate Service Domain"
                  : "Edit generated domain"}
              </DialogTitle>
              <DialogDescription>
                {mode === "edit"
                  ? "Change its subdomain, port or who can open it."
                  : choosePrefix
                    ? "Pick its subdomain and the port your app is listening on."
                    : "Enter the port your app is listening on."}
              </DialogDescription>
            </DialogHeader>
            <FieldGroup>
              {choosePrefix ? (
                <form.Field name="prefix">
                  {(field) => (
                    <field.Text
                      label="Subdomain"
                      className="font-mono"
                      description={
                        clusterDomain
                          ? `.${clusterDomain}`
                          : "Your domain is assigned when you generate this one."
                      }
                    />
                  )}
                </form.Field>
              ) : null}
              <form.Field name="port">
                {(field) => (
                  <field.Text
                    label={mode === "generate" ? "Port" : "Target port"}
                    type="number"
                    inputMode="numeric"
                    min={1}
                    max={65535}
                    step={1}
                    placeholder={
                      defaultTargetPort === null
                        ? "Uses PORT"
                        : String(defaultTargetPort)
                    }
                    description={
                      defaultTargetPort === null
                        ? "Leave blank to use this service's PORT variable."
                        : `Leave blank to use this service's PORT variable, ${defaultTargetPort}.`
                    }
                  />
                )}
              </form.Field>
              {mode === "edit" || loginFrom ? <DomainLoginFields state={loginState} /> : null}
            </FieldGroup>
            <DialogFooter>
              <DialogClose
                render={
                  <Button
                    type="button"
                    variant="outline"
                    onMouseDown={(event) => event.preventDefault()}
                  />
                }
              >
                Cancel
              </DialogClose>
              <form.SubmitButton>
                {mode === "generate" ? "Generate Domain" : "Save domain"}
              </form.SubmitButton>
            </DialogFooter>
          </form.Form>
        </form.AppForm>
      </DialogContent>
    </Dialog>
  );
}
