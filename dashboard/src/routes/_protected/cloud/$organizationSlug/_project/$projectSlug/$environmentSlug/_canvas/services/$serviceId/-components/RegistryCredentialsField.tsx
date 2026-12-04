import { useState } from "react";
import { Button } from "#/components/ui/button";
import { SettingsRow, SettingsWorkspace } from "#/components/settings/settings-section";
import {
  getRegistryHostFromImageReference,
  registryCredentialSecretSchema,
  registryHostProblem,
  registryProvider,
} from "#/modules/config-store/registry-credentials";
import type { Write } from "#/modules/config-store/store-write";
import { ServiceRegistryCredentialForm } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/services/$serviceId/-components/ServiceRegistryCredentialForm";
import { ServiceRegistryCredentialSingleFieldEditor } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/services/$serviceId/-components/ServiceRegistryCredentialSingleFieldEditor";
import { PencilIcon } from "lucide-react";

/**
 * A private image's pull credentials: a summary once configured, else a prompt to add them, and the provider's form.
 * Saving is optimistic; the secret is never read back.
 */
export function RegistryCredentialsField({
  label = "Registry Credentials",
  image,
  configured,
  username,
  changed,
  baselineLabel,
  baselineValue,
  onSet,
  onClear,
  onRestore,
  startOpen = false,
  onClose,
}: {
  label?: string;
  image: string;
  configured: boolean;
  /** The saved username, when reads show it. */
  username: string | null;
  changed: boolean;
  baselineLabel?: string;
  baselineValue?: string;
  onSet: (value: { username: string; secret: string }) => Write;
  onClear: () => void;
  /** Turns the stored credentials back on, when there are some to restore. */
  onRestore?: () => void;
  startOpen?: boolean;
  onClose?: () => void;
}) {
  const [mode, setMode] = useState<"create" | "edit" | null>(startOpen ? "create" : null);
  const provider = registryProvider(image);
  const providerLabel = provider.label;
  const fixedUsername = provider.fixedUsername;
  const registryHost = getRegistryHostFromImageReference(image);
  // Credentials seal for one registry host, so a host Docker can't reach takes none.
  const problem = registryHostProblem(image);

  function close() {
    setMode(null);
    onClose?.();
  }

  function handleSubmit(value: { username: string; secret: string }) {
    onSet(value);
    close();
  }

  function handleDelete() {
    onClear();
    setMode(null);
  }

  // Most images are public: none yet is a quiet row, not a prompt.
  if (mode == null && !configured) {
    return (
      <SettingsRow label={label} hint={problem ?? "For private images."} commit="none" control={
        <>
          {onRestore ? <Button type="button" variant="ghost" onClick={onRestore}>Restore</Button> : null}
          <Button type="button" variant="outline" data-changed={changed || undefined} disabled={problem !== null} onClick={() => setMode("create")}>
            Add credentials
          </Button>
        </>
      } />
    );
  }

  if (mode == null) {
    return (
      <SettingsRow label={label} tone={changed ? "changed" : undefined} commit="change"
        hint={(
          <span title={changed && baselineValue != null ? `${baselineLabel ?? "Deployed"}: ${baselineValue}` : undefined}>
            {problem ?? `${providerLabel} · ${registryHost}${username ? ` · ${username}` : ""}`}
          </span>
        )}
        control={
        <>
          <Button type="button" variant="ghost" size="icon" disabled={problem !== null} onClick={() => setMode("edit")}>
            <PencilIcon />
            <span className="sr-only">Edit registry credentials</span>
          </Button>
          <Button type="button" variant="outline" onClick={handleDelete}>Disconnect</Button>
        </>
      } />
    );
  }

  return (
    <SettingsWorkspace label={label} hint={provider.description}>
      {fixedUsername != null ? (
        <ServiceRegistryCredentialSingleFieldEditor
          schema={registryCredentialSecretSchema}
          secretLabel={provider.secretLabel}
          baselineLabel={baselineLabel}
          baselineValue={baselineValue}
          isChanged={changed}
          multiline={provider.multiline}
          rows={provider.multiline ? 8 : undefined}
          onCommit={(secret) => {
            const transaction = onSet({
              username: fixedUsername,
              secret: secret.trim(),
            });
            close();
            return transaction;
          }}
          onClose={close}
        />
      ) : (
        <ServiceRegistryCredentialForm
          key={`${mode}:${username ?? ""}`}
          usernameLabel={provider.usernameLabel}
          secretLabel={provider.secretLabel}
          initialUsername={username ?? ""}
          baselineLabel={baselineLabel}
          baselineValue={baselineValue}
          isChanged={changed}
          onSubmit={handleSubmit}
          onClose={close}
        />
      )}
    </SettingsWorkspace>
  );
}
