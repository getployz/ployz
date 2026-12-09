import { useState, type ReactNode } from "react";
import { useTrafficPlan } from "#/modules/organization-setup/organization-setup.hooks";
import { PlusIcon } from "lucide-react";
import { Button } from "#/components/ui/button";
import type { ButtonVariants } from "#/components/ui/button-variants";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { useClusterName } from "#/modules/cluster-name/cluster-name.hooks";
import { useRoleGate } from "#/modules/organization/members.queries";
import { InstallCommand } from "./install-command";
import { ADD_SERVERS_REFUSED } from "./use-install-line";

/** The install line in a dialog. Each opening makes a new code. */
export function AddServerDialog({ organizationSlug, label = "Add server", variant = "ink", size, firstServer = false }: {
  organizationSlug: string;
  label?: ReactNode;
  variant?: ButtonVariants["variant"];
  size?: ButtonVariants["size"];
  /** No Server yet: the line founds the Cluster, with its choices under Options. */
  firstServer?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const gate = useRoleGate(organizationSlug, "servers:add", ADD_SERVERS_REFUSED);
  return (
    <>
      <Button type="button" variant={variant} size={size} disabled={!gate.allowed} title={gate.reason} onClick={() => setOpen(true)}>
        <PlusIcon data-icon="inline-start" />
        {label}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="sm:max-w-xl">
          <DialogHeader>
            <DialogTitle>{firstServer ? "Add your first server" : "Add a server"}</DialogTitle>
            <DialogDescription>Run this on any Linux server as root.</DialogDescription>
          </DialogHeader>
          {open && firstServer ? <FoundingCommand organizationSlug={organizationSlug} /> : null}
          {open && !firstServer ? <InstallCommand organizationSlug={organizationSlug} cluster={null} /> : null}
        </DialogContent>
      </Dialog>
    </>
  );
}

function FoundingCommand({ organizationSlug }: { organizationSlug: string }) {
  return <InstallCommand organizationSlug={organizationSlug} cluster={{ name: useClusterName(organizationSlug), traffic: useTrafficPlan(organizationSlug) }} />;
}
