import { type ReactNode, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { ExternalLinkIcon } from "lucide-react";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { CopyButton } from "#/components/copy-button";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Spinner } from "#/components/ui/spinner";
import { mayPassOnRetry, toErrorMessage } from "#/lib/error-message";
import { refusal } from "#/lib/refusal";
import {
  authKeyProblem,
  type ObservedServer,
  type PrivateAccessWant,
  TAILSCALE_MACHINES_URL,
} from "#/modules/private-access/private-access";
import { ProblemAlert, SecurityHint } from "#/modules/passkeys/passkey-problem";
import { problemOf } from "#/modules/passkeys/passkey-statement";
import { markUntrusted, type Problem, refusalProblem } from "#/modules/passkeys/passkey-trouble";
import { keptAnswer } from "#/modules/deploy-approval/kept-answer";
import { type BrowserOn, KeyNotApproved, sealAndApprove } from "#/modules/private-access/approved-key";
import { setPrivateAccessServerFn } from "#/modules/private-access/private-access.functions";
import { landAnswer, lastAnswerOptions, type PrivateAccessAnswer, privateAccessQueryOptions } from "#/modules/private-access/private-access.queries";

const LINUX = "tailscale up --accept-routes";

export function Integrations({ organizationSlug }: { organizationSlug: string }) {
  return (
    <div className="flex flex-col gap-6">
      <SettingsSection id="tailscale" title="Tailscale">
        <SettingsRow label="Private access" hint="Reach your services' private addresses from your tailnet." commit="none"
          control={<Button variant="outline" size="sm" nativeButton={false} render={<Link to="/cloud/$organizationSlug/~/servers/private-networking" params={{ organizationSlug }} />}>Open private networking</Button>} />
      </SettingsSection>
      <SettingsSection id="cloudflare" title="Cloudflare">
        <SettingsRow label="Cloudflare Tunnel" hint="Serve through Cloudflare with no open ports." commit="none"
          control={<Button variant="outline" size="sm" nativeButton={false} render={<Link to="/cloud/$organizationSlug/~/servers/public-networking" params={{ organizationSlug }} />}>Open public networking</Button>} />
      </SettingsSection>
      <SettingsSection id="github" title="GitHub">
        <SettingsRow label="GitHub" hint="Deploy from your repositories." commit="none"
          control={<Button variant="outline" size="sm" nativeButton={false} render={<Link to="/cloud/$organizationSlug/~/settings" params={{ organizationSlug }} search={{ section: "github" }} />}>Open GitHub</Button>} />
      </SettingsSection>
    </div>
  );
}

/** The Tailscale section's one flow at a time: the Connect form, a Connect in flight on it, or the Turn off dialog. */
type Tailscale =
  | { readonly at: "idle"; readonly offRefusal: string | null }
  | { readonly at: "form"; readonly key: string; readonly refusal: Problem | null; readonly unanswered?: true }
  | { readonly at: "connecting"; readonly key: string; readonly sending: boolean }
  | { readonly at: "turning_off" };

const IDLE: Tailscale = { at: "idle", offRefusal: null };

const refusalOf = (message: string) => refusalProblem(markUntrusted(refusal("refused", message)));
const distrusts = (message: string) => refusalOf(message).passkey === "untrusted";

export function TailscaleSection({ organizationSlug, editable }: { organizationSlug: string; editable: boolean }) {
  const queryClient = useQueryClient();
  const query = useQuery(privateAccessQueryOptions(organizationSlug));
  const observed = query.data ?? null;
  const [state, setState] = useState<Tailscale>(IDLE);
  const [approvals] = useState(() => keptAnswer<BrowserOn>());
  const last = useQuery(lastAnswerOptions(organizationSlug)).data ?? null;
  const rows = observed?.servers.map((server) => ({ ...server, state: stateOf(server, last) })) ?? [];
  const placed = rows.filter((row) => row.state !== "none").length;
  const serving = rows.filter((row) => row.state === "running").length;
  // Until Connect answers, a running router from a daemon that predates the probe may still be refused.
  const on = placed > 0 && state.at !== "connecting";
  const formOpen = state.at === "form" || state.at === "connecting";
  const refused = rows.some((row) => row.state === "refused");
  const failures = last === null ? [] : last.changed.failures.filter((failure) => !putRight(last.to, rows.find((row) => row.id === failure.id)?.state));
  const settle = (answer: PrivateAccessAnswer) => landAnswer(queryClient, organizationSlug, answer);
  /** A request's answer moves the section only if it still shows the flow that sent it. */
  const settleFrom = (from: "connecting" | "turning_off", next: Tailscale) => setState((now) => now.at === from ? next : now);
  const connect = async (key: string) => {
    setState({ at: "connecting", key, sending: false });
    let sealed: BrowserOn;
    try {
      sealed = await approvals.of(key, () => sealAndApprove(queryClient, organizationSlug, key));
    } catch (error) {
      return settleFrom("connecting", { at: "form", key, refusal: problemOf(error, (failure) => failure instanceof KeyNotApproved ? failure.message : toErrorMessage(failure, "Your servers didn't answer. Try again.")) });
    }
    settleFrom("connecting", { at: "connecting", key, sending: true });
    try {
      const changed = await setPrivateAccessServerFn({ data: { organizationSlug, to: "on", on: sealed } });
      approvals.drop();
      await settle({ to: "on", changed, at: Date.now() });
      const distrusted = changed.failures.some((failure) => distrusts(failure.message));
      settleFrom("connecting", changed.failures.length === 0 ? IDLE : { at: "form", key: distrusted ? key : "", refusal: null });
    } catch (error) {
      const message = toErrorMessage(error, "Your servers didn't answer. Try again.");
      if (mayPassOnRetry(error)) return settleFrom("connecting", { at: "form", key, unanswered: true, refusal: { message } });
      approvals.drop();
      settleFrom("connecting", { at: "form", key, refusal: refusalOf(message) });
    }
  };
  const leave = () => {
    approvals.drop();
    setState(IDLE);
  };

  return (
    <SettingsSection id="tailscale" title="Tailscale">
      <SettingsRow
        label="Private access"
        hint={hintOf(query.isPending, observed === null ? null : { serving, placed: on ? placed : 0, partial: observed.partial })}
        commit="none"
        control={(
          <>
            {on ? <StatusBadge serving={serving} servers={rows.length} /> : null}
            {editable && on ? <Button type="button" variant="outline" size="sm" onClick={() => setState({ at: "turning_off" })}>Turn off</Button> : null}
            {editable && observed !== null && !formOpen && (!on || serving < rows.length)
              ? <Button type="button" size="sm" onClick={() => setState({ at: "form", key: "", refusal: null })}>{refused ? "Try another key" : "Connect"}</Button>
              : null}
          </>
        )}
      >
        {state.at === "idle" && state.offRefusal !== null ? <p role="alert" className="text-sm text-destructive">{state.offRefusal}</p> : null}
        {failures.length === 0 ? null : (
          <ul role="alert" aria-label="Failures" className="flex flex-col gap-1 text-sm text-destructive">
            {failures.map((failure) => <li key={failure.id}>{failure.message}</li>)}
          </ul>
        )}
        {failures.some((failure) => distrusts(failure.message)) ? <SecurityHint passkey="untrusted" organizationSlug={organizationSlug} from="private-access" /> : null}
      </SettingsRow>
      {formOpen ? (
        <ConnectForm
          organizationSlug={organizationSlug}
          authKey={state.key}
          pending={state.at === "connecting"}
          action={state.at === "connecting" && state.sending ? "Connecting…" : state.at === "form" && state.unanswered === true ? "Try again" : "Connect"}
          refusal={state.at === "form" ? state.refusal : null}
          onKey={(key) => setState({ at: "form", key, refusal: state.at === "form" ? state.refusal : null })}
          onConnect={(key) => void connect(key)}
          onCancel={leave}
        />
      ) : null}
      {on ? <Routers rows={rows} /> : null}
      {on && serving > 0 ? (
        <>
          <SettingsRow label="Approve routes" hint={<>Approve each <span className="font-mono">ployz-router</span> machine's subnet route, or your tailnet can't reach your services.</>} commit="none"
            control={<Button variant="outline" size="sm" nativeButton={false} render={<a href={TAILSCALE_MACHINES_URL} target="_blank" rel="noreferrer" />}>Open Tailscale<ExternalLinkIcon aria-hidden /></Button>} />
          <SettingsRow label="On Linux devices, run" hint={<span className="font-mono break-all">{LINUX}</span>} commit="none"
            control={<CopyButton value={LINUX} label="Copy command" size="icon-xs" />} />
        </>
      ) : null}
      <ConfirmDialog
        open={state.at === "turning_off"}
        onOpenChange={(open) => {
          if (!open) setState(IDLE);
        }}
        title="Turn off private access?"
        description="Turning it on again needs a key and new route approvals."
        actionLabel="Turn off"
        pendingLabel="Turning off…"
        variant="destructive"
        onConfirm={async () => {
          try {
            await settle({ to: "off", changed: await setPrivateAccessServerFn({ data: { organizationSlug, to: "off" } }), at: Date.now() });
            settleFrom("turning_off", IDLE);
          } catch (error) {
            settleFrom("turning_off", { at: "idle", offRefusal: toErrorMessage(error, "Your servers didn't answer. Try again.") });
          }
        }}
      />
    </SettingsSection>
  );
}

/** How long a removal outranks the Servers' watch, which lists a removed router for a few seconds. */
const REMOVAL_LAG_MS = 30_000;

type RowState = ObservedServer["router"] | "refused";

/**
 * The last answer outranks the poll only where the poll lags: a router without a probe (from an older daemon) that Tailscale refused the key for
 * runs until it gives up, and a removed one is listed until the Servers' watch catches up.
 */
function stateOf(server: ObservedServer, last: PrivateAccessAnswer | null): RowState {
  if (server.router === "none" || last === null) return server.router;
  const failure = last.changed.failures.find((failed) => failed.id === server.id);
  if (last.to === "on") return failure?.problem === "key_refused" ? "refused" : server.router;
  const removed = failure === undefined && Date.now() - last.at < REMOVAL_LAG_MS && last.changed.servers.some((row) => row.id === server.id && !row.router);
  return removed ? "none" : server.router;
}

const putRight = (to: PrivateAccessWant, state: RowState | undefined) => to === "on" ? state === "running" : state === "none";

function hintOf(loading: boolean, routers: { serving: number; placed: number; partial: boolean } | null) {
  if (loading) return null;
  if (routers === null) return "Your servers aren't answering.";
  if (routers.placed === 0) return "Reach your services' private addresses from your tailnet.";
  if (routers.serving === 0) return "No router is running. Try another key.";
  return routers.partial ? "Some servers didn't answer." : "Reach your services' private addresses from your tailnet.";
}

function StatusBadge({ serving, servers }: { serving: number; servers: number }) {
  if (serving === 0) return <Badge variant="warning">Not connected</Badge>;
  if (serving < servers) return <Badge variant="warning">Partly connected</Badge>;
  return <Badge variant="success">Connected</Badge>;
}

const ROW_BADGE = {
  running: <Badge variant="success">Running</Badge>,
  refused: <Badge variant="destructive">Key refused</Badge>,
  stopped: <Badge variant="warning">Stopped</Badge>,
  none: <Badge variant="warning">No router</Badge>,
} satisfies Record<RowState, ReactNode>;

function Routers({ rows }: { rows: readonly (ObservedServer & { state: RowState })[] }) {
  return (
    <SettingsRow label="Routers" commit="none">
      <ul aria-label="Routers" className="flex flex-col gap-1 text-sm">
        {rows.map((row) => (
          <li key={row.id} className="flex items-center gap-2">
            <span className="min-w-0 flex-1 truncate">{row.name}</span>
            {ROW_BADGE[row.state]}
          </li>
        ))}
      </ul>
    </SettingsRow>
  );
}

function ConnectForm({ organizationSlug, authKey, pending, action, refusal, onKey, onConnect, onCancel }: {
  organizationSlug: string;
  authKey: string;
  pending: boolean;
  action: string;
  refusal: Problem | null;
  onKey: (key: string) => void;
  onConnect: (key: string) => void;
  onCancel: () => void;
}) {
  const problem = authKey === "" ? null : authKeyProblem(authKey);
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        if (!pending && authKey !== "" && problem === null) onConnect(authKey);
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape" && !pending) onCancel();
      }}
    >
      <SettingsRow
        label="Auth key"
        hint={<>Use a reusable key tagged <span className="font-mono">tag:ployz</span>.</>}
        commit="form"
        control={(
          <div className="flex w-full gap-2">
            <Input aria-label="Auth key" type="password" value={authKey} autoFocus spellCheck={false} autoComplete="off" disabled={pending}
              aria-invalid={problem !== null} aria-describedby={problem === null ? undefined : "auth-key-problem"} className="font-mono"
              onChange={(event) => onKey(event.target.value)} />
            <Button type="submit" size="sm" disabled={pending || authKey === "" || problem !== null}>{pending ? <Spinner /> : null}{action}</Button>
            <Button type="button" size="sm" variant="ghost" disabled={pending} onClick={onCancel}>Cancel</Button>
          </div>
        )}
      >
        {problem === null ? null : <p id="auth-key-problem" className="text-sm text-destructive">{problem}</p>}
        {refusal === null ? null : <ProblemAlert problem={refusal} organizationSlug={organizationSlug} from="private-access" />}
      </SettingsRow>
    </form>
  );
}
