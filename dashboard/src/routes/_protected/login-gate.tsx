import { useEffect, useRef, useState } from "react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { Schema } from "effect";
import { useAuth } from "#/auth/auth.hooks";
import { prefetchRemote } from "#/collections/route-data";
import { PloyzMark } from "#/components/icons/ployz-logo";
import { Avatar, AvatarFallback, AvatarImage } from "#/components/ui/avatar";
import { Button } from "#/components/ui/button";
import { buttonVariants } from "#/components/ui/button-variants";
import { Item, ItemContent, ItemDescription, ItemMedia, ItemTitle } from "#/components/ui/item";
import { Spinner } from "#/components/ui/spinner";
import { approveLogin, callbackTarget, loginSession, postLogin } from "#/modules/login-gate/login-approval";
import { loginDomainQueryOptions } from "#/modules/login-gate/login-gate.queries";
import type { LoginDomain } from "#/modules/login-gate/login-gate.server";
import { passkeyDeclined } from "#/modules/passkeys/passkey-statement";

const LoginGateSearch = Schema.Struct({ host: Schema.optional(Schema.String), to: Schema.optional(Schema.String) });

const hostnameOf = (host: string | undefined) => (host ?? "").trim().toLowerCase().replace(/\.$/u, "");

export const Route = createFileRoute("/_protected/login-gate")({
  staticData: { secret: true },
  validateSearch: Schema.toStandardSchemaV1(LoginGateSearch),
  loaderDeps: ({ search }) => ({ hostname: hostnameOf(search.host) }),
  loader: ({ context, deps }) => deps.hostname === "" ? undefined : prefetchRemote(context, loginDomainQueryOptions(deps.hostname)),
  head: () => ({ meta: [{ title: "Sign in" }] }),
  component: LoginGatePage,
});

function LoginGatePage() {
  const search = Route.useSearch();
  const hostname = hostnameOf(search.host);
  return (
    <main className="flex min-h-screen items-center justify-center px-4 py-12">
      <div className="w-full max-w-sm">
        {hostname === "" ? <NoAccess /> : <LoginGate hostname={hostname} to={callbackTarget(search.to)} />}
      </div>
    </main>
  );
}

function LoginGate({ hostname, to }: { hostname: string; to: string }) {
  const domain = useSuspenseQuery(loginDomainQueryOptions(hostname)).data;
  if (domain === null || domain.cluster === null) return <NoAccess />;
  return <SignIn hostname={hostname} to={to} domain={{ ...domain, cluster: domain.cluster }} />;
}

function NoAccess() {
  return (
    <div className="flex flex-col items-center gap-6 text-center">
      <PloyzMark className="size-11" decorative />
      <div className="flex flex-col gap-2">
        <h1 className="text-2xl font-semibold">No access</h1>
        <p className="text-sm text-muted-foreground">None of your organizations own this domain.</p>
      </div>
      <Link to="/cloud" className={buttonVariants({ variant: "outline" })}>Go to Cloud</Link>
    </div>
  );
}

type Stage = { kind: "checking" } | { kind: "ready" } | { kind: "signing" } | { kind: "failed"; message: string };

function SignIn({ hostname, to, domain }: { hostname: string; to: string; domain: LoginDomain & { cluster: string } }) {
  const session = useAuth();
  const [stage, setStage] = useState<Stage>({ kind: "checking" });
  const started = useRef(false);
  const user = session?.user;
  const place = user === undefined ? null : { user: user.id, organization: domain.organization.slug, cluster: domain.cluster };

  const sign = async () => {
    if (place === null) return;
    setStage({ kind: "signing" });
    try {
      await (await approveLogin(place, hostname)).send(async (approval) => postLogin(hostname, approval, to));
    } catch (error) {
      setStage({ kind: "failed", message: passkeyDeclined(error).message });
    }
  };

  useEffect(() => {
    if (started.current || place === null) return;
    started.current = true;
    void loginSession(place).then((held) => held === null ? setStage({ kind: "ready" }) : sign());
  });

  const busy = stage.kind === "checking" || stage.kind === "signing";
  return (
    <div className="flex flex-col gap-6">
      <PloyzMark className="size-11" decorative />
      <div className="flex flex-col gap-1">
        <h1 className="text-2xl font-semibold">Sign in to <span className="font-mono">{hostname}</span></h1>
        <p className="text-sm text-muted-foreground">{domain.organization.name} · {domain.environment}</p>
      </div>
      {user ? (
        <Item variant="outline">
          <ItemMedia>
            <Avatar>
              {user.image ? <AvatarImage src={user.image} alt="" /> : null}
              <AvatarFallback>{user.name.slice(0, 1).toUpperCase()}</AvatarFallback>
            </Avatar>
          </ItemMedia>
          <ItemContent>
            <ItemTitle>{user.name}</ItemTitle>
            <ItemDescription>{user.email}</ItemDescription>
          </ItemContent>
        </Item>
      ) : null}
      <Button className="w-full" disabled={busy} onClick={() => void sign()}>
        {busy ? <Spinner data-icon="inline-start" /> : null}
        Authenticate
      </Button>
      {stage.kind === "failed" ? <p role="alert" className="text-sm text-destructive">{stage.message}</p> : null}
    </div>
  );
}
