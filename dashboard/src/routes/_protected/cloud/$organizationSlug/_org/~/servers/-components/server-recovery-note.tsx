import { KeyRoundIcon } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { docsUrl } from "#/lib/docs";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";

const RECOVERY_DOCS = docsUrl("/docs/servers/recovery-code#when-sealed-values-are-locked");

/** A Server whose Cluster waits for its Organization's Sealing Key: sealed values stay locked until someone recovers it. */
export function ServerRecoveryNote({ sealing }: { sealing: RuntimeMachineRecord["sealing"] }) {
  if (sealing?.kind !== "awaits_recovery") return null;
  return (
    <Alert>
      <KeyRoundIcon />
      <AlertTitle>Sealed values are locked</AlertTitle>
      <AlertDescription>
        Run <span className="font-mono">sudo ployz recover</span> on this server with your{" "}
        <a href={RECOVERY_DOCS} target="_blank" rel="noreferrer">recovery code</a>.
      </AlertDescription>
    </Alert>
  );
}
