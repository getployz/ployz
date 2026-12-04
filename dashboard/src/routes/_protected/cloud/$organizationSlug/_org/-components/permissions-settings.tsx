import { useState } from "react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { ShieldIcon } from "lucide-react";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsAddButton, SettingsFoot, SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { NativeSelect, NativeSelectOption } from "#/components/ui/native-select";
import { Spinner } from "#/components/ui/spinner";
import { useExclusiveMutation } from "#/hooks/use-exclusive-mutation";
import { toErrorMessage } from "#/lib/error-message";
import { projectsQuery, requireView, useStoreView } from "#/modules/config-store/store-view.queries";
import { useYouMay } from "#/modules/organization/members.queries";
import { ASKABLE, type Kind, KINDS, type OrganizationRule, RULE_ACTIONS, type RuleAction } from "#/modules/policy/decide";
import { setRuleServerFn } from "#/modules/policy/rules.functions";
import { organizationRulesQueryOptions, useRefreshOrganizationRules, useRemoveOrganizationRule } from "#/modules/policy/rules.queries";
import { calendarDay, useTimeZone } from "#/utils/time-zone";

type Effect = OrganizationRule["effect"];

const EFFECTS: ReadonlyArray<{ value: Effect; label: string; says: string }> = [
  { value: "ask", label: "Ask first", says: "Waits for a person to approve it" },
  { value: "deny", label: "Refuse", says: "Never runs" },
  { value: "allow", label: "Allow", says: "Runs without asking an agent's person first" },
];

const KIND_LABELS = { full: "People signed in", agent: "Agents", ci: "Tokens" } satisfies Record<Kind, string>;

export function PermissionsSettings({ organizationSlug }: { organizationSlug: string }) {
  const { data: { rules, protected: protectedPlaces } } = useSuspenseQuery(organizationRulesQueryOptions(organizationSlug));
  const mayEdit = useYouMay(organizationSlug, "org:settings") === true;
  const timeZone = useTimeZone();
  const [adding, setAdding] = useState(false);
  const remove = useRemoveOrganizationRule(organizationSlug);
  const refresh = useRefreshOrganizationRules(organizationSlug);

  return (
    <SettingsSection id="permissions" title="Permissions">
      {rules.length > 0 || protectedPlaces.length > 0 ? (
        <SettingsList label="Rules">
          {protectedPlaces.map((place) => (
            <SettingsListItem
              key={`protected\n${place}`}
              media={<ShieldIcon />}
              commit="none"
              label="Protected"
              hint={[place, "Built in", "Change it in the Environment's settings"].join(" · ")}
            />
          ))}
          {rules.map((rule) => (
            <SettingsListItem
              key={rule.id}
              media={<ShieldIcon />}
              commit="change"
              label={`${EFFECTS.find((effect) => effect.value === rule.effect)?.label ?? rule.effect}: ${rule.action}`}
              hint={[
                rule.place === null ? "Every environment" : rule.place === "removed" ? "A removed environment" : rule.place,
                rule.token !== null ? `Token ${rule.tokenName ?? rule.token}` : rule.kind === null ? "Everyone" : KIND_LABELS[rule.kind],
                `Set by ${rule.setBy ?? "someone who left"} on ${calendarDay(timeZone).format(new Date(rule.setAt))}`,
              ].join(" · ")}
              actions={mayEdit ? (
                <Button variant="ghost" size="sm" disabled={remove.isPending} onClick={() => remove.mutate(rule.id)}>
                  Remove
                </Button>
              ) : null}
            />
          ))}
        </SettingsList>
      ) : (
        <SettingsEmpty title="No rules">Ployz's built-in rules apply. Add one to ask first, refuse or allow a change.</SettingsEmpty>
      )}
      {mayEdit ? (
        <SettingsFoot>
          <SettingsAddButton onClick={() => setAdding(true)}>New rule</SettingsAddButton>
        </SettingsFoot>
      ) : null}
      {adding ? <NewRuleDialog organizationSlug={organizationSlug} onSet={refresh} onOpenChange={setAdding} /> : null}
    </SettingsSection>
  );
}

function NewRuleDialog({ organizationSlug, onSet, onOpenChange }: {
  organizationSlug: string;
  onSet: () => void;
  onOpenChange: (open: boolean) => void;
}) {
  const projects = requireView(useStoreView(organizationSlug, projectsQuery())).projects;
  const places = projects.flatMap((project) => project.environments.map((environment) => `${project.name}/${environment}`)).sort();
  const [effect, setEffect] = useState<Effect>("ask");
  const [action, setAction] = useState<RuleAction>("deploy");
  const [place, setPlace] = useState("");
  const [kind, setKind] = useState<Kind | "">("");
  const actions = effect === "ask" ? RULE_ACTIONS.filter((candidate) => ASKABLE.includes(candidate)) : RULE_ACTIONS;
  const chosen = actions.includes(action) ? action : "deploy";
  const [project = "", environment = ""] = place.split("/");
  const set = useExclusiveMutation({
    mutationFn: () => setRuleServerFn({ data: {
      organizationSlug, effect, action: chosen,
      place: place === "" ? null : { project, environment },
      kind: kind === "" ? null : kind,
    } }),
    onSuccess: () => {
      onSet();
      onOpenChange(false);
    },
  });

  return (
    <Dialog open onOpenChange={(open) => set.holding || onOpenChange(open)}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>New rule</DialogTitle>
          <DialogDescription>A refusal beats asking first, and asking first beats allowing.</DialogDescription>
        </DialogHeader>
        <form
          id="rule-form"
          onSubmit={(event) => {
            event.preventDefault();
            set.mutate();
          }}
        >
          <FieldGroup>
            <Field>
              <FieldLabel htmlFor="rule-effect">Rule</FieldLabel>
              <NativeSelect id="rule-effect" value={effect} onChange={(event) => setEffect(EFFECTS.find((option) => option.value === event.target.value)?.value ?? "ask")}>
                {EFFECTS.map((option) => <NativeSelectOption key={option.value} value={option.value}>{option.label}</NativeSelectOption>)}
              </NativeSelect>
              <FieldDescription>{EFFECTS.find((option) => option.value === effect)?.says}.</FieldDescription>
            </Field>
            <Field>
              <FieldLabel htmlFor="rule-action">Change</FieldLabel>
              <NativeSelect id="rule-action" value={chosen} onChange={(event) => setAction(actions.find((candidate) => candidate === event.target.value) ?? "deploy")}>
                {actions.map((candidate) => <NativeSelectOption key={candidate} value={candidate}>{candidate}</NativeSelectOption>)}
              </NativeSelect>
            </Field>
            <Field>
              <FieldLabel htmlFor="rule-place">Environment</FieldLabel>
              <NativeSelect id="rule-place" value={place} onChange={(event) => setPlace(event.target.value)}>
                <NativeSelectOption value="">Every environment</NativeSelectOption>
                {places.map((candidate) => <NativeSelectOption key={candidate} value={candidate}>{candidate}</NativeSelectOption>)}
              </NativeSelect>
            </Field>
            <Field>
              <FieldLabel htmlFor="rule-kind">For</FieldLabel>
              <NativeSelect id="rule-kind" value={kind} onChange={(event) => setKind(KINDS.find((candidate) => candidate === event.target.value) ?? "")}>
                <NativeSelectOption value="">Everyone</NativeSelectOption>
                {KINDS.map((candidate) => <NativeSelectOption key={candidate} value={candidate}>{KIND_LABELS[candidate]}</NativeSelectOption>)}
              </NativeSelect>
              <FieldDescription>In the dashboard, your own click answers an ask.</FieldDescription>
            </Field>
            {set.error ? <p role="alert" className="text-sm text-destructive">{toErrorMessage(set.error, "Couldn't set the rule.")}</p> : null}
          </FieldGroup>
        </form>
        <DialogFooter>
          <DialogClose render={<Button variant="outline" disabled={set.holding} />}>Cancel</DialogClose>
          <Button type="submit" form="rule-form" disabled={set.holding}>
            {set.holding ? <Spinner data-icon="inline-start" /> : null}
            Set rule
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
