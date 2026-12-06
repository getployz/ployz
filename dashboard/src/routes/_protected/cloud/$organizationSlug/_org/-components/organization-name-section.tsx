import { useState } from "react";
import { Schema } from "effect";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { ConfirmableInput, type ConfirmStatus } from "#/components/store-write/confirmable-input";
import { toErrorMessage } from "#/lib/error-message";
import { useMemberGate } from "#/modules/organization/members.queries";
import { OrganizationName } from "#/modules/organization/organization-state";
import { useOrganizationName, useRenameOrganization } from "#/modules/organization/organization-state.queries";

const isName = Schema.is(OrganizationName);

/** The Organization's name. Its slug, and so its URLs, stay. */
export function OrganizationNameSection({ organizationSlug }: { organizationSlug: string }) {
  const name = useOrganizationName(organizationSlug);
  return (
    <SettingsSection id="name" title="Name">
      {/* Keyed so a rename saved here or elsewhere starts a fresh draft. */}
      <OrganizationNameRow key={name} organizationSlug={organizationSlug} name={name} />
    </SettingsSection>
  );
}

function OrganizationNameRow({ organizationSlug, name }: { organizationSlug: string; name: string }) {
  const [draft, setDraft] = useState(name);
  // A support visit may not rename a customer's Organization; the settings loader has the members, so a member's role is known.
  const gate = useMemberGate(organizationSlug, "org:settings");
  const locked = !gate.allowed;
  const rename = useRenameOrganization();
  const edit = (value: string) => {
    setDraft(value);
    rename.reset();
  };
  const next = draft.trim();
  const error = next === name || isName(next) ? null : next === "" ? "Enter a name." : "64 characters at most.";
  const isDirty = next !== name;
  const submit = () => {
    if (isDirty && error === null) rename.mutate({ data: { organizationSlug, name: next } });
  };
  const status: ConfirmStatus | undefined = rename.isPending
    ? { phase: "saving" }
    : rename.isError ? { phase: "failed", reason: toErrorMessage(rename.error, "Could not rename"), onRetry: submit } : undefined;
  return (
    <SettingsRow
      label="Display name"
      hint={`Shown in the account menu, invites and alert emails.${gate.reason ? ` ${gate.reason}` : ""}`}
      commit="confirm"
      control={(
        <ConfirmableInput id="organization-name" aria-label="Display name" value={draft} onValueChange={edit} error={error}
          disabled={locked} status={status} isDirty={isDirty} onCancel={() => edit(name)} onConfirm={submit} />
      )}
    />
  );
}
