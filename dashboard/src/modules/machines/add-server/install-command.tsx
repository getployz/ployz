import { useId, useState } from "react";
import { ChevronRightIcon, TerminalIcon } from "lucide-react";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Item, ItemContent, ItemGroup, ItemMedia, ItemTitle } from "#/components/ui/item";
import { Separator } from "#/components/ui/separator";
import { Spinner } from "#/components/ui/spinner";
import { clusterNameProblem } from "#/modules/cluster-name/cluster-name";
import type { ClusterNameControl } from "#/modules/cluster-name/cluster-name.hooks";
import { useRoleGate } from "#/modules/organization/members.queries";
import type { TrafficPlanControl } from "#/modules/organization-setup/organization-setup.hooks";
import { TrafficPlanPicker, useTunnelTokenMissing } from "#/modules/organization-setup/traffic-plan-picker";
import { InstallTabs } from "./copy-block";
import { ADD_SERVERS_REFUSED, type useMintInstallLine } from "./use-install-line";

const STEPS = ["Run the command", "Paste the token", "It joins"] as const;

/**
 * One Server's install line. Before the first Server, `cluster` tucks the Cluster's choices under it: its name, and how
 * visitors reach your apps. Every later Server joins under its own approval, so its line says how.
 */
export function InstallCommand({ organizationSlug, cluster, mint, steps = true }: {
  organizationSlug: string;
  /**
   * The Cluster's choices, for the line that founds it: its name, and the traffic plan Setup may have chosen, which Get
   * install command saves as public ports when none is. Null once a Server is in.
   */
  cluster: { readonly name: ClusterNameControl; readonly traffic: TrafficPlanControl } | null;
  /** The caller's, so the line it minted outlives this card. */
  mint: ReturnType<typeof useMintInstallLine>;
  /** The three steps under the line. The dialog leaves them out. */
  steps?: boolean;
}) {
  const gate = useRoleGate(organizationSlug, "servers:add", ADD_SERVERS_REFUSED);
  const operate = useRoleGate(organizationSlug, "servers:operate");
  const saved = cluster?.name.view.name ?? "";
  const [name, setName] = useState(saved);
  const plan = cluster?.traffic.plan ?? null;
  const tokenMissing = useTunnelTokenMissing(organizationSlug, plan);
  const [open, setOpen] = useState(plan?.kind === "tunnel");
  const [saving, setSaving] = useState(false);
  const nameProblem = clusterNameProblem(name);

  const getLine = async () => {
    if (cluster !== null && name !== saved && nameProblem === null) cluster.name.rename(name);
    if (cluster !== null && plan === null) {
      setSaving(true);
      try {
        await cluster.traffic.choose({ kind: "public" });
      } catch {
        return;
      } finally {
        setSaving(false);
      }
    }
    mint.mutate();
  };

  const line = gate.reason === ADD_SERVERS_REFUSED ? (
    <p className="text-sm text-muted-foreground">{ADD_SERVERS_REFUSED}</p>
  ) : mint.data === undefined ? (
    <div className="flex flex-col gap-2">
      <Button
        variant="ink"
        className="w-fit"
        disabled={!gate.allowed || saving || mint.isPending || tokenMissing || (cluster !== null && nameProblem !== null)}
        title={gate.reason}
        onClick={() => void getLine()}
      >
        {saving || mint.isPending ? <Spinner data-icon="inline-start" /> : <TerminalIcon data-icon="inline-start" />}
        Get install command
      </Button>
      {tokenMissing ? <p role="status" className="text-sm text-muted-foreground">Paste your Cloudflare token again, or use public ports.</p> : null}
    </div>
  ) : (
    <div className="flex flex-col gap-3">
      <InstallTabs organizationSlug={organizationSlug} target={mint.data} />
      <p className="text-sm text-warning">Shown once. Works for one server, for 24 hours.</p>
      {cluster === null ? (
        <p className="text-sm text-muted-foreground">
          The server waits for your approval to join: approve it under Waiting for approval on the Servers page, then
          run the line again.
        </p>
      ) : (
        <div className="flex items-center gap-2 text-sm text-muted-foreground">
          <Spinner />
          Waiting for your server…
        </div>
      )}
      {cluster !== null && plan?.kind === "tunnel" ? (
        <p className="text-sm text-muted-foreground">Keep this tab open until your server joins. Cloudflare Tunnel is set up then.</p>
      ) : null}
    </div>
  );

  return (
    <div className="flex flex-col gap-4">
      {line}
      {cluster !== null && mint.data === undefined && gate.reason !== ADD_SERVERS_REFUSED ? (
        <Collapsible
          open={open}
          onOpenChange={setOpen}
        >
          <CollapsibleTrigger className="group flex items-center gap-1 text-sm text-muted-foreground hover:text-foreground">
            <ChevronRightIcon aria-hidden className="size-3.5 transition-transform group-data-panel-open:rotate-90" />
            Cluster name and web traffic
          </CollapsibleTrigger>
          <CollapsibleContent>
            <div className="mt-3 flex min-w-0 flex-col gap-4 rounded-lg border p-3">
              <ClusterNameField name={name} problem={nameProblem} disabled={!operate.allowed} onName={setName} />
              <TrafficPlanPicker organizationSlug={organizationSlug} traffic={cluster.traffic} disabled={!operate.allowed} />
            </div>
          </CollapsibleContent>
        </Collapsible>
      ) : null}
      {steps ? (
        <>
          <Separator />
          <ItemGroup className="grid gap-2 sm:grid-cols-3">
            {STEPS.map((title, index) => (
              <Item key={title} size="sm">
                <ItemMedia variant="icon">{index + 1}</ItemMedia>
                <ItemContent>
                  <ItemTitle>{title}</ItemTitle>
                </ItemContent>
              </Item>
            ))}
          </ItemGroup>
        </>
      ) : null}
    </div>
  );
}

function ClusterNameField({ name, problem, disabled, onName }: {
  name: string;
  problem: string | null;
  disabled: boolean;
  onName: (name: string) => void;
}) {
  const id = useId();
  const hint = useId();
  return (
    <Field>
      <FieldLabel htmlFor={id}>Cluster name</FieldLabel>
      <Input
        id={id}
        value={name}
        disabled={disabled}
        spellCheck={false}
        autoComplete="off"
        className="font-mono sm:max-w-xs"
        aria-invalid={problem !== null}
        aria-describedby={hint}
        onChange={(event) => onName(event.target.value)}
      />
      <FieldDescription id={hint} className={problem === null ? undefined : "text-destructive"}>
        {problem ?? <>Private addresses end in <span className="font-mono break-all">.{name}.ployz.internal</span>.</>}
      </FieldDescription>
    </Field>
  );
}
