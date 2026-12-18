import { useState } from "react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import { ServiceCreateCommand } from "#/routes/_protected/cloud/$organizationSlug/_project/-components/service-create/service-create-command";
import type { CreatePanel } from "#/routes/_protected/cloud/$organizationSlug/_project/-components/service-create/create-menu-items";
import type { FlowPosition } from "./types";
import type { CreatedService } from "../../../../-components/service-create/useServiceCreator";

export function ServiceCreatorDialog({
  open,
  onOpenChange,
  panel,
  position,
  groupId,
  params,
  onCreateVolume,
  onCreateConfig,
  onCreated,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  panel: CreatePanel;
  position: FlowPosition;
  groupId?: string | null;
  params: {
    organizationSlug: string;
    projectSlug: string;
    environmentSlug: string;
  };
  onCreateVolume: () => void;
  onCreateConfig: () => void;
  onCreated: (created: CreatedService, stillHere: boolean) => void | Promise<void>;
}) {
  // Escape or a click outside can't close it mid-create: the new service opens once it's saved.
  const [creating, setCreating] = useState(false);
  return (
    <Dialog open={open} onOpenChange={(next) => { if (next || !creating) onOpenChange(next); }}>
      <DialogContent
        className="max-w-md overflow-hidden"
        padding="none"
        showCloseButton={false}
        surface="unstyled"
      >
        <DialogHeader className="sr-only">
          <DialogTitle>Create service</DialogTitle>
          <DialogDescription>
            Choose a source for the new service.
          </DialogDescription>
        </DialogHeader>
        <ServiceCreateCommand
          mode="service"
          initialPanel={panel}
          organizationSlug={params.organizationSlug}
          projectSlug={params.projectSlug}
          environmentSlug={params.environmentSlug}
          canvasPosition={position}
          canvasGroupId={groupId}
          onCreateVolume={onCreateVolume}
          onCreateConfig={onCreateConfig}
          onCreated={onCreated}
          onPendingChange={setCreating}
        />
      </DialogContent>
    </Dialog>
  );
}
