import { useReducer } from "react";
import { CheckIcon } from "lucide-react";
import { toast } from "sonner";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldContent, FieldDescription, FieldError, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { VariableValueInput } from "./VariableValueInput";
import type { ReferenceTarget } from "#/modules/variables/variable-autocomplete";
import { sealedValueProblem } from "@ployz/sdk/authority";
import { getSealedVariableCollisionMessage } from "#/modules/variables/variable-raw-editor";
import { parseDisplayToParts } from "#/modules/variables/variable-template";
import { variableKeyError, variableNameFold, type VariableRecord } from "#/modules/variables/variables";
import type { SealedControls, VariableAddInput } from "./variable-types";

type VariableAddFormState = {
  key: string;
  value: string;
  sealed: boolean;
  exported: boolean;
  /** The key names an existing variable: confirm before replacing it. */
  confirmingOverwrite: boolean;
};

type VariableAddFormAction =
  | { type: "keyChanged"; value: string }
  | { type: "valueChanged"; value: string }
  | { type: "sealedChanged"; checked: boolean }
  | { type: "exportedChanged"; checked: boolean }
  | { type: "overwriteRequested" }
  | { type: "overwriteCleared" }
  | { type: "reset" };

function createVariableAddFormState(draft?: VariableAddInput): VariableAddFormState {
  return {
    key: draft?.key ?? "",
    value: draft?.value ?? "",
    sealed: draft?.sealed ?? false,
    exported: draft?.exported ?? false,
    confirmingOverwrite: false,
  };
}

/** Why `value` can't be saved: a `${{ service.KEY }}` names no Service of the Environment (`serviceNames`). */
function referenceError(value: string, serviceNames: readonly string[] | undefined) {
  if (serviceNames === undefined) return null;
  const [unknown] = parseDisplayToParts(value, (slug) => serviceNames.includes(slug)).unresolved;
  return unknown === undefined ? null : `There's no service named ${unknown} to reference in this environment.`;
}

function variableAddFormReducer(
  state: VariableAddFormState,
  action: VariableAddFormAction,
): VariableAddFormState {
  switch (action.type) {
    case "keyChanged":
      return { ...state, key: action.value };
    case "valueChanged":
      return { ...state, value: action.value };
    case "sealedChanged":
      return { ...state, sealed: action.checked };
    case "exportedChanged":
      return { ...state, exported: action.checked };
    case "overwriteRequested":
      return { ...state, confirmingOverwrite: true };
    case "overwriteCleared":
      return { ...state, confirmingOverwrite: false };
    case "reset":
      return createVariableAddFormState();
  }
}

export function VariableAddForm({
  variables,
  onCreateVariable,
  onCancel,
  sealing,
  valueTargets,
  serviceNames,
  initial,
}: {
  variables: VariableRecord[];
  /** Saves in the background; a refusal reopens the form with `initial`. */
  onCreateVariable: (input: VariableAddInput) => void;
  onCancel: () => void;
  /** What was typed before a refusal. */
  initial?: VariableAddInput;
  /** Offers Sealed; none: the form adds plain variables only. */
  sealing?: SealedControls;
  valueTargets?: ReferenceTarget[];
  /** Every Service of the Environment, which a value's `${{ service.KEY }}` may name; none: unchecked. */
  serviceNames?: readonly string[];
}) {
  const [state, dispatch] = useReducer(
    variableAddFormReducer,
    initial,
    createVariableAddFormState,
  );

  function closeForm() {
    dispatch({ type: "reset" });
    onCancel();
  }

  const typedKey = state.key.trim();
  const keyError = typedKey ? variableKeyError(typedKey) : null;
  const replaced = variables.find((variable) => variableNameFold(variable.key) === variableNameFold(typedKey));
  const keptCase = !replaced && typedKey !== typedKey.toUpperCase();
  // A secret sealed here needs a value: Add waits for one rather than saying so before anything is typed.
  const awaitsSecret = sealing?.state === "ready" && state.sealed && state.value === "";
  const valueError = !state.sealed
    ? referenceError(state.value, serviceNames)
    : sealing?.state === "ready" && !awaitsSecret
      ? sealedValueProblem(typedKey, state.value)
      : state.value.includes("${{") ? "A sealed value is stored as-is. Untick Sealed to use a reference." : null;

  function handleAdd() {
    const key = typedKey;
    // Invalid input stays in the form, as typed, with the reason under it.
    if (!key || keyError || valueError || awaitsSecret) return;

    const existing = variables.find((variable) => variableNameFold(variable.key) === variableNameFold(key));
    if (existing) {
      if (existing.value.type === "sealed") {
        toast.error(getSealedVariableCollisionMessage(existing.key));
        return;
      }
      dispatch({ type: "overwriteRequested" });
      return;
    }

    save();
  }

  /** Writes the variable as the form has it, sealed or not; an overwrite replaces the existing one, under its name. */
  function save() {
    onCreateVariable({
      key: replaced?.key ?? typedKey,
      value: state.value,
      sealed: state.sealed,
      exported: state.exported,
    });
    closeForm();
  }

  return (
    <>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          handleAdd();
        }}
      >
      <FieldGroup>
        <Field>
          <FieldLabel htmlFor="variable-key">Key</FieldLabel>
          <Input
            id="variable-key"
            autoFocus
            placeholder="VARIABLE_NAME"
            value={state.key}
            onChange={(event) =>
              dispatch({ type: "keyChanged", value: event.target.value })
            }
            className="font-mono text-xs"
            aria-invalid={keyError ? true : undefined}
          />
          {keyError ? <FieldError>{keyError}</FieldError> : keptCase ? (
            <FieldDescription>Saved as <code>{typedKey}</code>, not {typedKey.toUpperCase()}</FieldDescription>
          ) : null}
        </Field>
        <Field>
          <FieldLabel htmlFor="variable-value">Value</FieldLabel>
          {state.sealed ? (
            <Input
              id="variable-value"
              type="password"
              placeholder="VALUE"
              value={state.value}
              onChange={(event) =>
                dispatch({ type: "valueChanged", value: event.target.value })
              }
              className="font-mono text-xs"
            />
          ) : (
            <VariableValueInput
              id="variable-value"
              placeholder="VALUE"
              value={state.value}
              onValueChange={(value) =>
                dispatch({ type: "valueChanged", value })
              }
              targets={valueTargets ?? []}
              className="font-mono text-xs"
            />
          )}
          {valueError ? <FieldError>{valueError}</FieldError> : null}
        </Field>
        <FieldGroup>
          {sealing ? (
            <Field orientation="horizontal" data-disabled={sealing.state === "no_server" && !state.sealed ? true : undefined}>
              <Checkbox
                id="new-variable-sealed"
                checked={state.sealed}
                // A Sealed draft back from a refusal can still be unticked.
                disabled={sealing.state === "no_server" && !state.sealed}
                onCheckedChange={(checked) => {
                  dispatch({
                    type: "sealedChanged",
                    checked: Boolean(checked),
                  });
                }}
              />
              <FieldContent>
                <FieldLabel htmlFor="new-variable-sealed">
                  Sealed
                </FieldLabel>
                {sealing.state === "no_server" ? (
                  <FieldDescription>Needs a server. {sealing.addServer}</FieldDescription>
                ) : null}
              </FieldContent>
            </Field>
          ) : null}
          <Field orientation="horizontal">
            <Checkbox
              id="new-variable-exported"
              checked={state.exported}
              onCheckedChange={(checked) =>
                dispatch({
                  type: "exportedChanged",
                  checked: Boolean(checked),
                })
              }
            />
            <FieldLabel
              htmlFor="new-variable-exported"
            >
              Exported
            </FieldLabel>
          </Field>
        </FieldGroup>
        <div className="flex items-center gap-2">
          <Button
            type="submit"
            disabled={!typedKey || keyError !== null || valueError !== null || awaitsSecret}
          >
            <CheckIcon data-icon="inline-start" />
            Add
          </Button>
          <Button
            type="button"
            variant="outline"
            onClick={closeForm}
          >
            Cancel
          </Button>
        </div>
      </FieldGroup>
      </form>

      <ConfirmDialog
        open={state.confirmingOverwrite}
        onOpenChange={(open) => {
          if (!open) dispatch({ type: "overwriteCleared" });
        }}
        title={replaced ? `Replace ${replaced.key}?` : "Variable overwrite detected"}
        description={replaced && replaced.key !== typedKey
          ? `${typedKey} and ${replaced.key} are one variable. This replaces ${replaced.key}’s value.`
          : "This will replace the existing variable’s value."}
        actionLabel="Overwrite"
        pendingLabel="Overwriting…"
        variant="destructive"
        onConfirm={save}
      />
    </>
  );
}
