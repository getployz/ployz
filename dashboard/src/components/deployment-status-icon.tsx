import { CircleCheckIcon, CircleDashedIcon, CircleDotIcon, CircleHelpIcon, CircleSlashIcon, CircleXIcon } from "lucide-react";
/** A run's status as a light. */
export type DeploymentLight = "queued" | "deploying" | "deployed" | "failed" | "unknown" | "cancelled";

/** A Deployment's status, or one node's outcome in it, as an icon; its label always accompanies it. */
export function DeploymentStatusIcon({ status }: { status: DeploymentLight }) {
  switch (status) {
    case "deployed": return <CircleCheckIcon className="text-success" />;
    case "failed": return <CircleXIcon className="text-destructive" />;
    case "unknown": return <CircleHelpIcon className="text-warning" />;
    case "cancelled": return <CircleSlashIcon className="text-muted-foreground" />;
    case "queued": return <CircleDashedIcon className="text-muted-foreground" />;
    default: return <CircleDotIcon className="text-info" />;
  }
}
