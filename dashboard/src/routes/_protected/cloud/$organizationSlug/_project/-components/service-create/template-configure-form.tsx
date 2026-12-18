import { useState, type FormEvent } from "react";
import { ArrowLeftIcon } from "lucide-react";
import type { JsonValue } from "@ployz/sdk";
import { Button } from "#/components/ui/button";
import { FieldError } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Label } from "#/components/ui/label";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { inputRuleError } from "#/lib/input-rules";
import { SourcePickerLayout } from "./source-picker-layout";
import { type TemplateDomainChoice, type TemplateInput, type TemplateSpec, type TemplateVariant } from "#/modules/config-store/store-view-types";

export type TemplateConfigureSubmission = {
  name?: string;
  inputs: Record<string, JsonValue>;
  secretInputs: Record<string, string>;
  domains: Record<string, TemplateDomainChoice>;
};

type DomainMode = "generated" | "custom" | "none";

const DOMAIN_MODE_LABELS = {
  generated: "Generated domain",
  custom: "Custom domain",
  none: "Private only",
} as const satisfies Record<DomainMode, string>;

type DomainDraft = {
  mode: DomainMode;
  hostname: string;
};

function initialTextValue(input: TemplateInput): string {
  if (input.default !== undefined && input.default !== null) {
    return String(input.default);
  }
  if (input.kind === "select" && input.options && input.options.length > 0 && input.required) {
    return input.options[0] ?? "";
  }
  return "";
}

/**
 * Plain Ployz-native form opened on demand when a template has a required un-defaulted input
 * or the user picks Customize. Keeps inputs flat and never sends `kind: "secret"` values to
 * `TemplatePlanQuery`.
 */
export function TemplateConfigureForm({
  template,
  variants = [],
  disabled,
  blocked,
  onBack,
  onVariantChange,
  onSubmit,
}: {
  template: TemplateSpec;
  /** The template's variants from the catalog, the default first; a picker shows when there are two or more. */
  variants?: readonly TemplateVariant[];
  disabled: boolean;
  blocked: string | null;
  onBack: () => void;
  onVariantChange?: (variant: string) => void;
  onSubmit: (values: TemplateConfigureSubmission) => void;
}) {
  const inputs = template.inputs ?? [];
  const publicServices = template.services.filter((service) => service.public != null);

  const [name, setName] = useState("");
  const [textValues, setTextValues] = useState<Record<string, string>>(() =>
    Object.fromEntries(
      inputs.filter((input) => input.kind !== "boolean").map((input) => [input.key, initialTextValue(input)]),
    ),
  );
  const [boolValues, setBoolValues] = useState<Record<string, boolean>>(() =>
    Object.fromEntries(
      inputs.filter((input) => input.kind === "boolean").map((input) => [input.key, input.default === true]),
    ),
  );
  const [domains, setDomains] = useState<Record<string, DomainDraft>>(() =>
    Object.fromEntries(publicServices.map((service) => [service.key, { mode: "generated", hostname: "" }])),
  );
  const [errors, setErrors] = useState<Record<string, string>>({});

  function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (disabled || blocked !== null) return;

    const nextErrors: Record<string, string> = {};
    const plainInputs: Record<string, JsonValue> = {};
    const secretInputs: Record<string, string> = {};

    for (const input of inputs) {
      if (input.kind === "boolean") {
        plainInputs[input.key] = Boolean(boolValues[input.key]);
        continue;
      }
      const raw = textValues[input.key] ?? "";
      const text = raw.trim();
      if (text.length === 0) {
        if (input.required) {
          nextErrors[input.key] = `${input.label} is required.`;
        }
        continue;
      }
      const ruleError = input.kind === "secret" || input.kind === "string"
        ? inputRuleError(input.label, input, input.kind === "secret" ? raw : text)
        : null;
      if (ruleError !== null) {
        nextErrors[input.key] = ruleError;
        continue;
      }
      if (input.kind === "secret") {
        secretInputs[input.key] = raw;
      } else if (input.kind === "number") {
        const parsed = Number(text);
        if (!Number.isFinite(parsed)) {
          nextErrors[input.key] = `${input.label} must be a number.`;
          continue;
        }
        if (input.min !== undefined && parsed < input.min) {
          nextErrors[input.key] = `${input.label} must be at least ${input.min}.`;
          continue;
        }
        if (input.max !== undefined && parsed > input.max) {
          nextErrors[input.key] = `${input.label} must be at most ${input.max}.`;
          continue;
        }
        plainInputs[input.key] = parsed;
      } else {
        plainInputs[input.key] = text;
      }
    }

    const domainChoices: Record<string, TemplateDomainChoice> = {};
    for (const service of publicServices) {
      const draft = domains[service.key] ?? { mode: "generated", hostname: "" };
      if (draft.mode === "custom") {
        const hostname = draft.hostname.trim();
        if (hostname.length === 0) {
          nextErrors[`domain:${service.key}`] = "Enter a custom hostname.";
          continue;
        }
        domainChoices[service.key] = { kind: "custom", hostname };
      } else if (draft.mode === "none") {
        domainChoices[service.key] = { kind: "none" };
      } else {
        domainChoices[service.key] = { kind: "generated" };
      }
    }

    if (Object.keys(nextErrors).length > 0) {
      setErrors(nextErrors);
      return;
    }

    setErrors({});
    onSubmit({
      name: name.trim() || undefined,
      inputs: plainInputs,
      secretInputs,
      domains: domainChoices,
    });
  }

  return (
    <SourcePickerLayout title={`Configure ${template.name}`}>
      <form className="flex flex-col gap-4" onSubmit={handleSubmit}>
        <div className="flex items-start gap-2">
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Back to templates"
            disabled={disabled}
            onClick={onBack}
          >
            <ArrowLeftIcon />
          </Button>
          <div className="min-w-0 flex-1">
            <p className="text-sm font-medium">{template.name}</p>
            <p className="text-xs text-muted-foreground">{template.description}</p>
          </div>
        </div>

        <div className="flex max-h-80 flex-col gap-4 overflow-y-auto pr-1">
          {variants[0] !== undefined && variants.length > 1 ? (
            <VariantField
              variants={variants}
              current={template.variant ?? variants[0].id}
              disabled={disabled}
              onChange={(next) => onVariantChange?.(next)}
            />
          ) : null}
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="template-name-prefix">Name prefix</Label>
            <Input
              id="template-name-prefix"
              placeholder={template.id ?? template.name.toLowerCase()}
              value={name}
              disabled={disabled}
              onChange={(event) => setName(event.target.value)}
            />
            <p className="text-xs text-muted-foreground">
              Optional prefix for staged service and volume names.
            </p>
          </div>

          {inputs.map((input) => {
            const fieldId = `template-input-${input.key}`;
            const fieldError = errors[input.key];

            if (input.kind === "boolean") {
              return (
                <div key={input.key} className="flex items-center justify-between gap-3">
                  <div className="min-w-0">
                    <Label htmlFor={fieldId}>{input.label}</Label>
                    {input.hint ? <p className="text-xs text-muted-foreground">{input.hint}</p> : null}
                  </div>
                  <Switch
                    id={fieldId}
                    checked={Boolean(boolValues[input.key])}
                    disabled={disabled}
                    onCheckedChange={(checked) => setBoolValues((prev) => ({ ...prev, [input.key]: checked }))}
                  />
                </div>
              );
            }

            const current = textValues[input.key] ?? "";

            if (input.kind === "select") {
              const options = input.options ?? [];
              return (
                <div key={input.key} className="flex flex-col gap-1.5">
                  <Label htmlFor={fieldId}>
                    {input.label}
                    {input.required ? <span className="text-destructive"> *</span> : null}
                  </Label>
                  <Select
                    value={current}
                    disabled={disabled}
                    onValueChange={(next) => {
                      if (next !== null) setTextValues((prev) => ({ ...prev, [input.key]: next }));
                    }}
                  >
                    <SelectTrigger id={fieldId} aria-label={input.label}>
                      <SelectValue placeholder="Select an option" />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectGroup>
                        {options.map((option) => (
                          <SelectItem key={option} value={option}>
                            {option}
                          </SelectItem>
                        ))}
                      </SelectGroup>
                    </SelectContent>
                  </Select>
                  {input.hint ? <p className="text-xs text-muted-foreground">{input.hint}</p> : null}
                  {fieldError ? <FieldError>{fieldError}</FieldError> : null}
                </div>
              );
            }

            return (
              <div key={input.key} className="flex flex-col gap-1.5">
                <Label htmlFor={fieldId}>
                  {input.label}
                  {input.required ? <span className="text-destructive"> *</span> : null}
                </Label>
                <Input
                  id={fieldId}
                  type={input.kind === "secret" ? "password" : input.kind === "number" ? "number" : "text"}
                  autoComplete={input.kind === "secret" ? "new-password" : input.format === "email" ? "email" : "off"}
                  inputMode={input.format === "email" ? "email" : undefined}
                  min={input.min}
                  max={input.max}
                  value={current}
                  disabled={disabled}
                  onChange={(event) => setTextValues((prev) => ({ ...prev, [input.key]: event.target.value }))}
                />
                {input.kind === "secret" ? (
                  <p className="text-xs text-muted-foreground">
                    {input.hint ? `${input.hint} ` : ""}Sealed in your browser before saving.
                  </p>
                ) : input.hint ? (
                  <p className="text-xs text-muted-foreground">{input.hint}</p>
                ) : null}
                {fieldError ? <FieldError>{fieldError}</FieldError> : null}
              </div>
            );
          })}

          {publicServices.map((service) => {
            const draft = domains[service.key] ?? { mode: "generated", hostname: "" };
            const domainError = errors[`domain:${service.key}`];
            const label = publicServices.length > 1 ? `Public domain (${service.key})` : "Public domain";
            const selectId = `template-domain-${service.key}`;
            const hostnameId = `template-domain-host-${service.key}`;
            return (
              <div key={service.key} className="flex flex-col gap-1.5">
                <Label htmlFor={selectId}>{label}</Label>
                <Select
                  value={draft.mode}
                  disabled={disabled}
                  onValueChange={(next) => {
                    if (next === "generated" || next === "custom" || next === "none") {
                      setDomains((prev) => ({
                        ...prev,
                        [service.key]: { ...(prev[service.key] ?? { mode: "generated", hostname: "" }), mode: next },
                      }));
                    }
                  }}
                >
                  <SelectTrigger id={selectId} aria-label={label}>
                    <SelectValue>{DOMAIN_MODE_LABELS[draft.mode]}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      <SelectItem value="generated">Generated domain</SelectItem>
                      <SelectItem value="custom">Custom domain</SelectItem>
                      <SelectItem value="none">Private only</SelectItem>
                    </SelectGroup>
                  </SelectContent>
                </Select>
                {draft.mode === "custom" ? (
                  <Input
                    id={hostnameId}
                    aria-label={`${label} hostname`}
                    className="font-mono"
                    placeholder="app.example.com"
                    value={draft.hostname}
                    disabled={disabled}
                    onChange={(event) =>
                      setDomains((prev) => ({
                        ...prev,
                        [service.key]: {
                          ...(prev[service.key] ?? { mode: "generated", hostname: "" }),
                          hostname: event.target.value,
                        },
                      }))
                    }
                  />
                ) : null}
                {domainError ? <FieldError>{domainError}</FieldError> : null}
              </div>
            );
          })}
        </div>

        {blocked ? <p className="text-xs text-muted-foreground">{blocked}</p> : null}

        <div className="flex items-center justify-end gap-2">
          <Button type="button" variant="outline" disabled={disabled} onClick={onBack}>
            Cancel
          </Button>
          <Button type="submit" disabled={disabled || blocked !== null}>
            Stage template
          </Button>
        </div>
      </form>
    </SourcePickerLayout>
  );
}

function VariantField({
  variants,
  current,
  disabled,
  onChange,
}: {
  variants: readonly TemplateVariant[];
  current: string;
  disabled: boolean;
  onChange: (variant: string) => void;
}) {
  const picked = variants.find((variant) => variant.id === current);
  return (
    <div className="flex flex-col gap-1.5">
      <Label htmlFor="template-variant">Variant</Label>
      <Select
        value={current}
        disabled={disabled}
        onValueChange={(next) => {
          if (next !== null && next !== current) onChange(next);
        }}
      >
        <SelectTrigger id="template-variant" aria-label="Variant">
          <SelectValue>{picked?.name ?? current}</SelectValue>
        </SelectTrigger>
        <SelectContent>
          <SelectGroup>
            {variants.map((variant) => (
              <SelectItem key={variant.id} value={variant.id}>
                {variant.name}
              </SelectItem>
            ))}
          </SelectGroup>
        </SelectContent>
      </Select>
      {picked ? <p className="text-xs text-muted-foreground">{picked.description}</p> : null}
    </div>
  );
}
