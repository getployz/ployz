import { Link } from "@tanstack/react-router";
import { CopyButton } from "#/components/copy-button";
import type { InstallKey } from "#/modules/passkeys/passkeys.server";

export function CopyBlock({ value }: { value: string }) {
  return (
    <div className="relative">
      <pre className="ph-no-capture max-h-56 overflow-auto rounded-md border border-border bg-muted p-3 pr-24 font-mono text-xs leading-relaxed text-foreground">
        <code className="whitespace-pre-wrap break-all">{value}</code>
      </pre>
      <CopyButton value={value} showLabel variant="outline" className="absolute top-2 right-2" />
    </div>
  );
}

/** Why a line can't carry a key of yours yet, and what to do about it. */
export function MissingKey({ organizationSlug, installKey }: { organizationSlug: string; installKey: Exclude<InstallKey, { kind: "key" }> }) {
  if (installKey.kind === "unreachable") {
    return <p role="status" className="text-sm text-muted-foreground">Your servers can't be reached. Try again when they're online.</p>;
  }
  if (installKey.kind === "untrusted") {
    return (
      <div className="flex flex-col gap-2 text-sm">
        <p>
          Your servers don't trust a passkey of yours yet.{" "}
          {installKey.trustedBy.length > 0
            ? `${installKey.trustedBy.join(", ")} can add servers. Your servers trust their passkey.`
            : "Add servers with ployz server add from an approved device."}
        </p>
        {installKey.yours === null ? null : (
          <>
            <p className="text-muted-foreground">To trust your passkey, run this as root on each server:</p>
            <CopyBlock value={`sudo ployz key add ${installKey.yours}`} />
          </>
        )}
      </div>
    );
  }
  return (
    <p role="status" className="text-sm">
      Add a passkey before your first server. Your new cluster trusts it from the start, so it never runs without a key.{" "}
      <Link to="/cloud/$organizationSlug/~/account" params={{ organizationSlug }} className="underline">Add a passkey</Link>, then
      come back here.
    </p>
  );
}
