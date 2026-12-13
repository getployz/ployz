import { lazy, Suspense, useState, useTransition, type FormEvent } from "react";
import { createFileRoute, useLocation } from "@tanstack/react-router";
import { Schema } from "effect";
import { authClient } from "#/auth/auth-client";
import { useAuth } from "#/auth/auth.hooks";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Spinner } from "#/components/ui/spinner";
import { LoginPanel } from "#/routes/_public/-components/LoginPanel";

const DeviceTrust = lazy(() => import("#/modules/devices/device-trust").then(({ DeviceTrust }) => ({ default: DeviceTrust })));

const DeviceSearch = Schema.Struct({
  user_code: Schema.optional(Schema.String),
  device: Schema.optional(Schema.String),
  organization: Schema.optional(Schema.String),
});

// `ployz login` sends the user here with its code (RFC 8628 verification_uri_complete), and with `device`, the code of
// this computer's Device to approve once it is signed in, in `organization` when the terminal was already signed in.
export const Route = createFileRoute("/device")({
  staticData: { secret: true },
  validateSearch: Schema.toStandardSchemaV1(DeviceSearch),
  head: () => ({ meta: [{ title: "Sign in the Ployz CLI" }] }),
  component: DevicePage,
});

type Outcome = "approved" | "denied";
type NamedOrganization = { id: string; slug: string };

function organizationOf(session: { activeOrganizationId?: string | null; activeOrganizationSlug?: string | null }) {
  const { activeOrganizationId: id, activeOrganizationSlug: slug } = session;
  return id && slug ? { id, slug } : null;
}

function DevicePage() {
  const session = useAuth();
  return (
    <main className="flex min-h-screen items-center justify-center px-4 py-12">
      <div className="w-full max-w-md">
        {/* Signed out: LoginPanel returns here, code included, after sign-in. */}
        {session ? <DeviceApproval email={session.user.email} organization={organizationOf(session.session)} /> : <DeviceSignIn />}
      </div>
    </main>
  );
}

function DeviceSignIn() {
  const callbackURL = useLocation({ select: (location) => location.href });
  return <LoginPanel title="Sign in to Ployz" description="Push-to-deploy on your own servers." action="Continue with GitHub" callbackURL={callbackURL} />;
}

function DeviceApproval({ email, organization }: { email: string; organization: NamedOrganization | null }) {
  const search = Route.useSearch();
  const device = search.device?.trim().toLowerCase();
  const [signedIn, setSignedIn] = useState(search.user_code === undefined);
  const slug = search.organization || organization?.slug;
  if (signedIn && device && slug) {
    return (
      <Suspense fallback={<p role="status">Checking this computer…</p>}>
        <DeviceTrust organizationSlug={slug} code={device} />
      </Suspense>
    );
  }
  return <SignInApproval email={email} organization={organization} onApproved={() => setSignedIn(true)} />;
}

function SignInApproval({ email, organization, onApproved }: { email: string; organization: NamedOrganization | null; onApproved: () => void }) {
  const search = Route.useSearch();
  const [code, setCode] = useState(search.user_code ?? "");
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, startTransition] = useTransition();

  function decide(decision: Outcome) {
    setError(null);
    startTransition(async () => {
      const userCode = code.trim();
      // Opening the code claims it for this user; only then may this user decide it.
      const claimed = await authClient.device({ query: { user_code: userCode } });
      if (claimed.error) {
        setError(claimed.error.error_description);
        return;
      }
      if (claimed.data.status !== "pending") {
        setError("This code was already used. Run ployz login again.");
        return;
      }
      const decided = decision === "approved"
        // The Organization this page named, not whichever one the session acts in by the time Approve lands.
        // better-auth's typed body knows only userCode; fetchOptions.body merges into the request body.
        ? await authClient.device.approve({ userCode, fetchOptions: { body: { organizationId: organization?.id } } })
        : await authClient.device.deny({ userCode });
      if (decided.error) {
        setError(decided.error.error_description);
        return;
      }
      setOutcome(decision);
      if (decision === "approved") onApproved();
    });
  }

  function approve(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    decide("approved");
  }

  if (outcome !== null) {
    return (
      <div className="flex flex-col items-center gap-2 text-center">
        <h1 className="text-2xl font-semibold">
          {outcome === "approved" ? "Your terminal is signed in" : "Sign-in denied"}
        </h1>
        <p className="text-sm text-muted-foreground">
          {outcome === "approved" ? "You can close this tab and return to your terminal." : "The terminal that asked was not signed in."}
        </p>
      </div>
    );
  }

  return (
    <form className="flex flex-col items-center gap-6 text-center" onSubmit={approve}>
      <div className="flex flex-col gap-1">
        <h1 className="text-2xl font-semibold">Sign in the Ployz CLI</h1>
        <p className="text-sm text-muted-foreground">
          Signed in as {email}{organization ? ` in ${organization.slug}` : ""}. Approve only if this code matches your terminal.
        </p>
      </div>
      <Input
        aria-label="Code shown in your terminal"
        className="text-center font-mono tracking-widest"
        value={code}
        onChange={(event) => setCode(event.target.value)}
        placeholder="ABCD1234"
        autoComplete="off"
        required
      />
      <div className="flex w-full gap-2">
        <Button type="button" variant="outline" className="flex-1" disabled={pending} onClick={() => decide("denied")}>
          Deny
        </Button>
        <Button type="submit" className="flex-1" disabled={pending}>
          {pending ? <Spinner data-icon="inline-start" /> : null}
          Approve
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
