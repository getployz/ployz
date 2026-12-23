import { useState, useTransition, type FormEvent } from "react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useLocation } from "@tanstack/react-router";
import { useServerFn } from "@tanstack/react-start";
import { Button } from "#/components/ui/button";
import { Label } from "#/components/ui/label";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { prefetchRemote } from "#/collections/route-data";
import { connectAgentServerFn } from "#/modules/agent/connect.functions";
import { connectChoicesQueryOptions, connectPageQuery } from "#/modules/agent/connect.queries";
import { remoteAgentsEnabled } from "#/modules/agent/connect.server";
import { runAppEffect } from "#/server/run.server";
import { LoginPanel } from "#/routes/_public/-components/LoginPanel";
import { toErrorMessage } from "#/lib/error-message";

// An agent's OAuth authorize request lands here twice: signed out to sign in, then signed in to grant access.
export const Route = createFileRoute("/connect")({
  server: {
    handlers: {
      ANY: async ({ request, next }) =>
        (await runAppEffect(remoteAgentsEnabled, { signal: request.signal })) ? next() : new Response(null, { status: 404 }),
    },
  },
  head: () => ({ meta: [{ title: "Connect an agent to Ployz" }] }),
  loader: ({ context }) => prefetchRemote(context, connectChoicesQueryOptions(connectPageQuery())),
  component: ConnectPage,
});

type Organization = { readonly id: string; readonly slug: string; readonly name: string };
type Agent = { readonly name: string | null; readonly host: string; readonly publisher: string | null };

function ConnectPage() {
  const choices = useSuspenseQuery(connectChoicesQueryOptions(connectPageQuery())).data;
  return (
    <main className="flex min-h-screen items-center justify-center px-4 py-12">
      <div className="w-full max-w-md">
        {choices === null ? <ConnectSignIn /> : <ConnectConsent email={choices.email} organizations={choices.organizations} selected={choices.selected} agent={choices.agent} />}
      </div>
    </main>
  );
}

function ConnectSignIn() {
  const callbackURL = useLocation({ select: (location) => location.href });
  return <LoginPanel title="Sign in to connect an agent" description="Your agent will act as you in one Organization." action="Continue with GitHub" callbackURL={callbackURL} />;
}

function ConnectConsent({ email, organizations, selected, agent }: { email: string; organizations: ReadonlyArray<Organization>; selected: string | null; agent: Agent | null }) {
  const decide = useServerFn(connectAgentServerFn);
  const [organizationId, setOrganizationId] = useState(selected ?? "");
  const picked = organizations.find((organization) => organization.id === organizationId);
  const [error, setError] = useState<string | null>(null);
  const [pending, startTransition] = useTransition();

  function answer(accept: boolean) {
    setError(null);
    startTransition(async () => {
      try {
        const decided = await decide({ data: { organizationId, accept, oauthQuery: connectPageQuery() } });
        window.location.href = decided.url;
      } catch (failure) {
        setError(toErrorMessage(failure, "Ployz couldn't record your answer. Try again."));
      }
    });
  }

  function allow(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    answer(true);
  }

  if (agent === null) {
    return (
      <div className="flex flex-col items-center gap-2 text-center">
        <h1 className="text-2xl font-semibold">This link is no longer valid</h1>
        <p className="text-sm text-muted-foreground">Ask your agent to connect again.</p>
      </div>
    );
  }

  if (organizations.length === 0) {
    return (
      <div className="flex flex-col items-center gap-2 text-center">
        <h1 className="text-2xl font-semibold">No Organization to connect</h1>
        <p className="text-sm text-muted-foreground">Signed in as {email}. Create or join an Organization, then connect your agent again.</p>
      </div>
    );
  }

  return (
    <form className="flex flex-col gap-6" onSubmit={allow}>
      <div className="flex flex-col gap-1 text-center">
        <h1 className="text-2xl font-semibold">Connect {agent.name ?? "an agent"} to Ployz</h1>
        {agent.publisher === null ? null : (
          <p className="text-sm">
            From <span className="font-mono">{agent.publisher}</span>
          </p>
        )}
        <p className="text-sm">
          Returns to <span className="font-mono">{agent.host}</span>
        </p>
        <p className="text-sm text-muted-foreground">
          Signed in as {email}. The agent can read and change this Organization as you. Deploys and destroys wait for your approval, except deploys from a branch you already approved.
        </p>
      </div>
      <div className="flex flex-col gap-2">
        <Label htmlFor="connect-organization">Organization</Label>
        <Select value={organizationId} onValueChange={(next) => { if (next) setOrganizationId(next); }}>
          <SelectTrigger id="connect-organization" className="w-full">
            <SelectValue>{picked ? `${picked.name} · ${picked.slug}` : null}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              {organizations.map((organization) => (
                <SelectItem key={organization.id} value={organization.id} label={organization.name}>{organization.name} · {organization.slug}</SelectItem>
              ))}
            </SelectGroup>
          </SelectContent>
        </Select>
      </div>
      <div className="flex w-full gap-2">
        <Button type="button" variant="outline" className="flex-1" disabled={pending} onClick={() => answer(false)}>
          Deny
        </Button>
        <Button type="submit" className="flex-1" disabled={pending}>
          {pending ? <Spinner data-icon="inline-start" /> : null}
          Allow
        </Button>
      </div>
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      ) : null}
    </form>
  );
}
