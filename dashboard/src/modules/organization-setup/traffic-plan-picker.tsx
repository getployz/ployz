import { useState } from "react";
import { Item, ItemContent, ItemDescription, ItemGroup, ItemTitle } from "#/components/ui/item";
import { cn } from "#/lib/utils";
import { useHeldCloudflare } from "#/modules/ingress/cloudflare-setup";
import { CloudflareTunnelDialog } from "#/modules/ingress/cloudflare-tunnel-dialog";
import type { TrafficPlan } from "./organization-setup";
import type { TrafficPlanControl } from "./organization-setup.hooks";

/** Whether a tunnel plan still needs its token in this tab before an install line can found with it. */
export function useTunnelTokenMissing(organizationSlug: string, plan: TrafficPlan | null) {
  const held = useHeldCloudflare(organizationSlug);
  return plan?.kind === "tunnel" && !(held !== undefined && held.kind !== "done" && held.zone === plan.zone);
}

/**
 * How visitors will reach your apps, chosen before the first Server: public ports, or Cloudflare Tunnel through its
 * dialog. Setup, the first-run card, Add servers and Public networking all show this one picker over the one saved plan.
 */
export function TrafficPlanPicker({ organizationSlug, traffic, disabled = false, onChosen }: {
  organizationSlug: string;
  traffic: TrafficPlanControl;
  disabled?: boolean;
  onChosen?: () => void;
}) {
  const [dialog, setDialog] = useState(false);
  const { plan } = traffic;
  const tokenMissing = useTunnelTokenMissing(organizationSlug, plan);
  return (
    <>
      <ItemGroup className="grid gap-2 sm:grid-cols-2">
        <PlanOption title="Public ports" chosen={plan?.kind === "public"} disabled={disabled}
          description="Your servers open ports 80 and 443. Works anywhere."
          onClick={() => void traffic.choose({ kind: "public" }).then(onChosen, () => {})} />
        <PlanOption title="Cloudflare Tunnel" chosen={plan?.kind === "tunnel"} disabled={disabled}
          description={plan?.kind !== "tunnel" ? "Visitors arrive through Cloudflare. Your servers open no ports."
            : tokenMissing ? <>On <span className="font-mono">{plan.zone}</span>. Paste your token again before your first server.</>
            : <>On <span className="font-mono">{plan.zone}</span>. Set up when your first server joins.</>}
          onClick={() => setDialog(true)} />
      </ItemGroup>
      <CloudflareTunnelDialog organizationSlug={organizationSlug} open={dialog} onOpenChange={setDialog} submitLabel="Use Cloudflare Tunnel"
        onZone={async (choice) => {
          await traffic.chooseTunnel(choice);
          onChosen?.();
        }} />
    </>
  );
}

function PlanOption({ title, description, chosen, disabled, onClick }: {
  title: string;
  description: React.ReactNode;
  chosen: boolean;
  disabled: boolean;
  onClick: () => void;
}) {
  return (
    <Item variant="outline" render={<button type="button" aria-pressed={chosen} disabled={disabled} onClick={onClick} />}
      className={cn("cursor-pointer text-left hover:bg-muted disabled:cursor-default disabled:opacity-60", chosen && "border-foreground")}>
      <ItemContent>
        <ItemTitle>{title}</ItemTitle>
        <ItemDescription>{description}</ItemDescription>
      </ItemContent>
    </Item>
  );
}
