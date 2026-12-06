import { RowWarning } from "#/components/settings/row-warning";
import { Button } from "#/components/ui/button";
import { serverStatus } from "#/modules/machines/server-status";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";

export function PolicyStalled({ machine, onRetry }: { machine: RuntimeMachineRecord; onRetry: () => void }) {
  return (
    <RowWarning action={<Button variant="link" size="xs" onClick={onRetry}>Try again</Button>}>
      {machine.name} hasn’t picked this up yet.{serverStatus(machine) === "offline" ? " It applies when it’s back online." : null}
    </RowWarning>
  );
}
