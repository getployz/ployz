import { useId, useState, type ReactNode } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { CheckIcon, CircleIcon, CloudIcon, GlobeIcon, XIcon } from "lucide-react";
import { CopyButton } from "#/components/copy-button";
import { SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Item, ItemContent, ItemDescription, ItemGroup, ItemMedia, ItemTitle } from "#/components/ui/item";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { cn } from "#/lib/utils";
import type { ClusterScope } from "#/modules/cluster/cluster-scope";
import { CloudflareTokenHelp } from "#/modules/ingress/cloudflare-token-help";
import { ZonePicker } from "#/modules/ingress/cloudflare-tunnel-dialog";
import { apiTokenProblem, normalizeZone, zoneProblem } from "#/modules/ingress/cloudflare.zone";
import { movesServed, type PlannedMove, type SwitchPlan } from "#/modules/ingress/addresses";
import { type ClusterIngressView, type LatestDoorsChange, switchProblem, wantWords } from "#/modules/ingress/doors";
import type { DoorsWant } from "#/modules/ingress/doors.states";
import { listCloudflareZonesServerFn, setUpCloudflareServerFn, switchDoorsServerFn } from "#/modules/ingress/doors.functions";
import { signSwitch } from "#/modules/ingress/switch-tap";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import { clusterIngressKeys, clusterIngressObservationQueryOptions, planDoorsSwitchQueryOptions, useClusterIngress } from "#/modules/ingress/doors.queries";
import { type StepState, switchSteps } from "#/modules/ingress/switch-progress";
import { useMemberGate } from "#/modules/organization/members.queries";
import { switching, useRetrySwitch } from "./public-networking";

type Step = "choose" | "connect" | "review" | "switch";

const STEPS = {
  tunnel: [{ step: "choose", label: "Choose" }, { step: "connect", label: "Connect Cloudflare" }, { step: "review", label: "Review" }, { step: "switch", label: "Switch" }],
  public: [{ step: "review", label: "Review" }, { step: "switch", label: "Switch" }],
} satisfies Record<DoorsWant, readonly { step: Step; label: string }[]>;

export const switchTitle = (to: DoorsWant) => (to === "tunnel" ? "Switch to Cloudflare Tunnel" : "Switch back to public ports");

/**
 * The switch between ways in as one page: Choose, Connect Cloudflare, Review, then the switch's own progress. A switch
 * under way shows its progress whoever opens the page; otherwise `to` picks the direction.
 */
export function SwitchFlow({ scope, to: asked }: { scope: ClusterScope; to: DoorsWant | undefined }) {
  const view = useClusterIngress(scope.organizationSlug);
  const editable = useMemberGate(scope.organizationSlug, "servers:operate").allowed;
  const { change } = view;
  const [following, setFollowing] = useState<{ readonly moves: readonly PlannedMove[] } | null>(null);
  const showProgress = following !== null || switching(change);
  const to: DoorsWant = showProgress && change !== null ? change.want : asked ?? (view.setup?.state === "active" ? "public" : "tunnel");
  const [step, setStep] = useState<Step>(to === "tunnel" ? "choose" : "review");
  const shown: Step = showProgress ? "switch" : step;
  const back = () => history.back();

  return (
    <div className="flex flex-col gap-6">
      <Stepper to={to} step={shown} />
      {!editable && shown !== "switch" ? (
        <p className="text-sm text-muted-foreground">Only owners and admins can switch.</p>
      ) : shown === "choose" ? (
        <ChooseStep onCancel={back} onContinue={() => setStep(switchProblem(view.setup, "tunnel", change) === null ? "review" : "connect")} />
      ) : shown === "connect" ? (
        <ConnectStep scope={scope} view={view} onBack={() => setStep("choose")}
          onConnected={(switched) => (switched ? setFollowing({ moves: [] }) : setStep("review"))} />
      ) : shown === "review" ? (
        <ReviewStep scope={scope} to={to} change={change} view={view}
          onBack={to === "tunnel" ? () => setStep("choose") : back} onSwitched={(moves) => setFollowing({ moves })} />
      ) : change === null ? null : (
        <SwitchProgress scope={scope} change={change} moves={following?.moves ?? null} />
      )}
    </div>
  );
}

function Stepper({ to, step }: { to: DoorsWant; step: Step }) {
  const steps = STEPS[to];
  const at = steps.findIndex((candidate) => candidate.step === step);
  return (
    <ol aria-label="Steps" className="flex flex-wrap items-center gap-x-4 gap-y-1 text-sm">
      {steps.map(({ step: name, label }, index) => (
        <li key={name} aria-current={index === at ? "step" : undefined}
          className={cn("flex items-center gap-2", index === at ? "font-medium text-foreground" : "text-muted-foreground")}>
          <span className={cn("flex size-5 items-center justify-center rounded-full border text-xs", index < at && "border-transparent bg-muted")}>
            {index < at ? <CheckIcon aria-hidden className="size-3" /> : index + 1}
          </span>
          {label}
        </li>
      ))}
    </ol>
  );
}

function Footer({ children }: { children: ReactNode }) {
  return <div className="flex flex-wrap items-center justify-end gap-2">{children}</div>;
}

function ChooseStep({ onCancel, onContinue }: { onCancel: () => void; onContinue: () => void }) {
  const [choice, setChoice] = useState<DoorsWant>("tunnel");
  const options = [
    { value: "public", icon: <GlobeIcon />, title: "Public ports", hint: "Ports 80 and 443 open. Ployz issues certificates.", current: true },
    { value: "tunnel", icon: <CloudIcon />, title: "Cloudflare Tunnel", hint: "No open ports. Your domain must be on Cloudflare.", current: false },
  ] as const;
  return (
    <>
      <p className="text-sm text-muted-foreground">Every server that takes web traffic switches. Apps keep running.</p>
      <RadioGroup value={choice} onValueChange={(next) => setChoice(next === "public" ? "public" : "tunnel")} aria-label="Way in" className="sm:grid-cols-2">
        {options.map((option) => (
          <Item key={option.value} variant="outline" render={<label />} className={cn("cursor-pointer", choice === option.value && "border-foreground")}>
            <ItemMedia variant="icon">{option.icon}</ItemMedia>
            <ItemContent>
              <ItemTitle>{option.title}{option.current ? <Badge variant="secondary">In use</Badge> : null}</ItemTitle>
              <ItemDescription>{option.hint}</ItemDescription>
            </ItemContent>
            <RadioGroupItem value={option.value} />
          </Item>
        ))}
      </RadioGroup>
      <Footer>
        <Button variant="ghost" onClick={onCancel}>Cancel</Button>
        <Button disabled={choice !== "tunnel"} onClick={onContinue}>Continue</Button>
      </Footer>
    </>
  );
}

type Connect = { readonly at: "token" } | { readonly at: "zone"; readonly zones: readonly string[] };

/** The token and zone, then Connect: setup creates the tunnel and runs it beside the ports, so nothing moves yet. */
function ConnectStep({ scope, view, onBack, onConnected }: {
  scope: ClusterScope;
  view: ClusterIngressView;
  onBack: () => void;
  onConnected: (switched: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const tokenId = useId();
  const zoneId = useId();
  const [token, setToken] = useState("");
  const [zone, setZone] = useState("");
  const [at, setAt] = useState<Connect>({ at: "token" });
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [tokenProblem, setTokenProblem] = useState<string | null>(null);
  const problem = at.at === "zone" && zone !== "" ? zoneProblem(zone, at.zones) : null;
  const settingUp = view.setup?.state === "setting_up";
  const run = async (work: () => Promise<void>, fallback: string) => {
    setBusy(true);
    setRefusal(null);
    try {
      await work();
    } catch (error) {
      setRefusal(toErrorMessage(error, fallback));
    } finally {
      setBusy(false);
    }
  };
  const findZones = () => run(async () => {
    const found = await listCloudflareZonesServerFn({ data: { organizationSlug: scope.organizationSlug, token: token.trim() } });
    if (zone === "" && found.zones.length === 1) setZone(found.zones[0] ?? "");
    setAt({ at: "zone", zones: found.zones });
  }, "Cloudflare didn't answer. Try again.");
  const connect = () => run(async () => {
    try {
      const row = await setUpCloudflareServerFn({ data: { organizationSlug: scope.organizationSlug, token: token.trim(), zone: normalizeZone(zone) } });
      setToken("");
      onConnected(row.switching);
    } finally {
      void queryClient.invalidateQueries({ queryKey: clusterIngressKeys.all });
    }
  }, "Ployz Cloud didn't answer. Try again.");

  return (
    <form className="flex flex-col gap-6" onSubmit={(event) => {
      event.preventDefault();
      if (busy || settingUp) return;
      if (at.at === "token" && token.trim() !== "") {
        const malformed = apiTokenProblem(token);
        setTokenProblem(malformed);
        if (malformed === null) void findZones();
      }
      if (at.at === "zone" && zone !== "" && problem === null) void connect();
    }}>
      {settingUp ? <p className="text-sm text-muted-foreground">Cloudflare is being set up. Wait for it to finish.</p> : null}
      <Field>
        <FieldLabel htmlFor={tokenId}>Cloudflare API token</FieldLabel>
        <Input id={tokenId} type="password" value={token} autoFocus autoComplete="off" spellCheck={false} className="font-mono"
          disabled={at.at !== "token" || busy || settingUp} aria-invalid={tokenProblem !== null}
          onChange={(event) => { setToken(event.target.value); setTokenProblem(null); }} />
        {tokenProblem === null ? null : <FieldError>{tokenProblem}</FieldError>}
        <FieldDescription><CloudflareTokenHelp /></FieldDescription>
      </Field>
      {at.at === "zone" ? (
        <Field>
          <FieldLabel htmlFor={zoneId}>Zone</FieldLabel>
          <ZonePicker id={zoneId} zones={at.zones} zone={zone} disabled={busy || at.zones.length === 0} invalid={problem !== null} onZone={setZone} />
          <FieldDescription className={problem === null ? undefined : "text-destructive"}>
            {problem ?? (at.zones.length === 0
              ? "This token can't see any zones. Give it access to your domain's zone."
              : <>Apps get addresses like <span className="font-mono break-all">web-production.{zone === "" ? "example.com" : normalizeZone(zone)}</span>. Nothing moves until you switch.</>)}
          </FieldDescription>
        </Field>
      ) : null}
      {refusal === null ? null : <p role="alert" className="text-sm text-destructive">{refusal}</p>}
      <Footer>
        <Button type="button" variant="ghost" disabled={busy} onClick={at.at === "zone" ? () => { setAt({ at: "token" }); setRefusal(null); } : onBack}>Back</Button>
        {at.at === "token" ? (
          <Button type="submit" disabled={busy || settingUp || token.trim() === ""}>{busy ? <Spinner data-icon="inline-start" /> : null}Find zones</Button>
        ) : (
          <Button type="submit" disabled={busy || zone === "" || problem !== null}>{busy ? <Spinner data-icon="inline-start" /> : null}Connect</Button>
        )}
      </Footer>
    </form>
  );
}

const plural = (count: number, one: string, many = `${one}s`) => `${count} ${count === 1 ? one : many}`;

export function switchLabel(plan: Pick<SwitchPlan, "to" | "moves">) {
  const count = plan.moves.length;
  if (plan.to === "tunnel") return count === 0 ? "Switch and close ports" : `Switch ${plural(count, "address", "addresses")} and close ports`;
  return count === 0 ? "Switch and open ports" : `Move ${plural(count, "address", "addresses")} back and open ports`;
}

function ReviewStep({ scope, to, change, view, onBack, onSwitched }: {
  scope: ClusterScope;
  to: DoorsWant;
  change: LatestDoorsChange | null;
  view: ClusterIngressView;
  onBack: () => void;
  onSwitched: (moves: readonly PlannedMove[]) => void;
}) {
  const queryClient = useQueryClient();
  const owner = useSessionOwner(scope.organizationSlug);
  const plan = useQuery(planDoorsSwitchQueryOptions(scope.organizationSlug, to));
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const problem = switchProblem(view.setup, to, change);
  const confirm = async (ready: SwitchPlan) => {
    setBusy(true);
    setRefusal(null);
    try {
      const signed = await signSwitch(scope.organizationSlug, to, owner);
      await switchDoorsServerFn({ data: { organizationSlug: scope.organizationSlug, to, signed } });
      await queryClient.invalidateQueries({ queryKey: clusterIngressKeys.all });
      onSwitched(ready.moves);
    } catch (error) {
      setRefusal(toErrorMessage(error, "Couldn't switch. Try again."));
    } finally {
      setBusy(false);
    }
  };
  if (plan.isPending) return <ReviewSkeleton />;
  if (plan.isError) {
    return (
      <Alert variant="destructive">
        <AlertTitle>Couldn't list what changes</AlertTitle>
        <AlertDescription>{toErrorMessage(plan.error, "Ployz Cloud didn't answer.")}</AlertDescription>
        <div className="mt-2"><Button variant="outline" size="sm" onClick={() => void plan.refetch()}>Try again</Button></div>
      </Alert>
    );
  }
  const ready = plan.data;
  const blocked = problem ?? ready.gap;
  return (
    <>
      <p className="text-sm text-muted-foreground">
        {to === "tunnel"
          ? <>Generated addresses move to <span className="font-mono">{ready.zone}</span>. Private addresses don't change.</>
          : <>Generated addresses move back to <span className="font-mono">{ready.hostedName}</span>. Private addresses don't change.</>}
      </p>
      {ready.partial ? <p className="text-sm text-warning">Some environments couldn't be read, so an address may be missing.</p> : null}
      <MovesSection plan={ready} />
      {ready.records.length === 0 ? null : <RecordsSection plan={ready} />}
      <AlsoSection plan={ready} />
      {blocked === null ? null : (
        <Alert variant="destructive">
          <AlertDescription>{blocked}</AlertDescription>
          {ready.gap !== null && problem === null ? <div className="mt-2"><Button variant="outline" size="sm" disabled={plan.isFetching} onClick={() => void plan.refetch()}>{plan.isFetching ? <Spinner data-icon="inline-start" /> : null}Check again</Button></div> : null}
        </Alert>
      )}
      {refusal === null ? null : <p role="alert" className="text-sm text-destructive">{refusal}</p>}
      <Footer>
        <Button variant="ghost" disabled={busy} onClick={onBack}>Back</Button>
        <Button variant={ready.moves.length > 0 ? "destructive" : "default"} disabled={busy || blocked !== null} onClick={() => void confirm(ready)}>
          {busy ? <Spinner data-icon="inline-start" /> : null}{switchLabel(ready)}
        </Button>
      </Footer>
    </>
  );
}

function ReviewSkeleton() {
  return (
    <div aria-hidden className="flex flex-col gap-3">
      <Skeleton className="h-5 w-2/3" />
      <Skeleton className="h-32 w-full" />
      <Skeleton className="h-24 w-full" />
    </div>
  );
}

const place = ({ service, environment }: { service: string; environment: string }) => (
  <span className="text-muted-foreground">{service} · {environment}</span>
);

function MovesSection({ plan }: { plan: SwitchPlan }) {
  if (plan.moves.length === 0) {
    return (
      <SettingsSection id="moves" title="Addresses">
        <SettingsRow label="No generated addresses" hint="New ones end in the new domain." commit="none" />
      </SettingsSection>
    );
  }
  return (
    <SettingsSection id="moves" title="Addresses" description="Old addresses stop working.">
      <SettingsList label="Addresses that change">
        {plan.moves.map((move) => (
          <SettingsListItem key={move.from} media={null} commit="none"
            label={<span className="flex flex-wrap items-center gap-x-2 font-mono font-normal break-all"><span className="text-muted-foreground">{move.from}</span><span aria-hidden>→</span><span>{move.to}</span></span>}
            hint={place(move)}
            actions={move.undeployed ? <Badge variant="outline">Not deployed</Badge> : null} />
        ))}
      </SettingsList>
    </SettingsSection>
  );
}

const recordText = (record: { type: string; name: string; value: string }) => `${record.type} ${record.name} → ${record.value}`;

function RecordsSection({ plan }: { plan: SwitchPlan }) {
  return (
    <SettingsSection id="records" title="Your domains" description={plan.to === "tunnel" ? "Update DNS after the switch." : "Update DNS once ports are open."}>
      <SettingsList label="DNS to update">
        {plan.records.map((record) => (
          <SettingsListItem key={record.hostname} media={null} commit="none"
            label={<span className="font-mono font-normal break-all">{record.hostname}</span>}
            hint={record.covered ? <>Nothing to change: <span className="font-mono">*.{plan.zone}</span> covers it.</>
              : record.tooDeep ? <span className="text-warning">Cloudflare's free certificate covers one level under {plan.zone}.</span>
              : record.next === null ? "Point it at your servers."
              : <span className="font-mono break-all">{recordText(record.next)}{plan.to === "tunnel" ? ", proxied" : ""}</span>}
            actions={record.next === null ? null : <CopyButton value={record.next.value} label="Copy target" size="icon-xs" />} />
        ))}
      </SettingsList>
    </SettingsSection>
  );
}

function AlsoSection({ plan }: { plan: SwitchPlan }) {
  const servers = plan.servers.length === 0 ? "every server" : plan.servers.join(", ");
  const redeploys = plan.redeploys.map(({ project, environment, services }) => `${services.join(", ")} (${project}/${environment})`).join("; ");
  const rows = plan.to === "tunnel" ? [
    { label: "Ports 80 and 443", hint: `Close on ${servers}.` },
    { label: "Certificates", hint: "Cloudflare serves them. Set SSL/TLS to Full." },
    ...redeploys === "" ? [] : [{ label: "Redeploys", hint: `${redeploys}, as they run now.` }],
  ] : [
    { label: "Ports 80 and 443", hint: `Open on ${servers}.` },
    { label: "Certificates", hint: "Ployz orders them again." },
    ...redeploys === "" ? [] : [{ label: "Redeploys", hint: `${redeploys}, as they run now.` }],
    ...plan.tunnelName === null ? [] : [{ label: "Left in Cloudflare", hint: `The tunnel ${plan.tunnelName} and the *.${plan.zone} record. Delete them when you're done.` }],
  ];
  return (
    <SettingsSection id="also" title="Also changes">
      {rows.map((row) => <SettingsRow key={row.label} label={row.label} hint={row.hint} commit="none" />)}
    </SettingsSection>
  );
}

const STEP_ICON = {
  done: <CheckIcon className="text-success" />,
  running: <Spinner />,
  waiting: <CircleIcon className="text-muted-foreground/50" />,
  failed: <XIcon className="text-destructive" />,
} satisfies Record<StepState, ReactNode>;

/** The switch's steps as its row reports them, live. Leaving the page leaves the switch running. */
function SwitchProgress({ scope, change, moves }: { scope: ClusterScope; change: LatestDoorsChange; moves: readonly PlannedMove[] | null }) {
  const navigate = useNavigate();
  const editable = useMemberGate(scope.organizationSlug, "servers:operate").allowed;
  const view = useClusterIngress(scope.organizationSlug);
  const retry = useRetrySwitch(scope);
  const running = switching(change);
  const observed = useQuery(clusterIngressObservationQueryOptions(scope.organizationSlug, running)).data ?? null;
  const steps = switchSteps(change, observed, moves === null ? null : movesServed(moves, observed));
  const params = { organizationSlug: scope.organizationSlug };
  const home = <Button variant="outline" nativeButton={false} render={<Link to="/cloud/$organizationSlug/~/servers/public-networking" params={params} />}>Back to public networking</Button>;
  const back: DoorsWant = change.want === "tunnel" ? "public" : "tunnel";
  return (
    <>
      {running ? <p className="text-sm text-muted-foreground">You can leave this page. The switch keeps going.</p> : null}
      {change.state === "finished" ? <p role="status" className="text-sm">Switched to {wantWords(change.want)}.</p> : null}
      {change.state === "failed" ? (
        <Alert variant="destructive">
          <AlertTitle>The switch stopped</AlertTitle>
          <AlertDescription>{change.failure}</AlertDescription>
        </Alert>
      ) : null}
      <ItemGroup aria-label="Switch steps" className="gap-0 rounded-lg border bg-card">
        {steps.map((step) => (
          <Item key={step.stage} className="rounded-none border-b last:border-b-0" data-state={step.state}>
            <ItemMedia variant="icon">{STEP_ICON[step.state]}</ItemMedia>
            <ItemContent>
              <ItemTitle className={step.state === "waiting" ? "text-muted-foreground" : undefined}>{step.label}</ItemTitle>
              {step.detail === null ? null : <ItemDescription>{step.detail}</ItemDescription>}
            </ItemContent>
          </Item>
        ))}
      </ItemGroup>
      {retry.refusal === null ? null : <p role="alert" className="text-sm text-destructive">{retry.refusal}</p>}
      <Footer>
        {change.state === "failed" && editable && switchProblem(view.setup, back, change) === null ? (
          <Button variant="outline" onClick={() => void navigate({ to: "/cloud/$organizationSlug/~/servers/public-networking/switch", params, search: { to: back } })}>Switch back</Button>
        ) : null}
        {change.state === "failed" && editable && switchProblem(view.setup, change.want, change) === null ? (
          <Button disabled={retry.pending} onClick={() => retry.run(change.want)}>{retry.pending ? <Spinner data-icon="inline-start" /> : null}Retry</Button>
        ) : null}
        {home}
      </Footer>
    </>
  );
}
