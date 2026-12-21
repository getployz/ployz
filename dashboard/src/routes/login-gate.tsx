import { useEffect, useState } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { Fingerprint, Lock } from "lucide-react";
import { PloyzMark } from "#/components/icons/ployz-logo";
import { Button } from "#/components/ui/button";
import { Card, CardContent } from "#/components/ui/card";
import { Spinner } from "#/components/ui/spinner";
import { approveLogin, callbackUrl, type LoginPlace, loginPlace } from "#/modules/login-gate/login-gate";
import { passkeyDeclined } from "#/modules/passkeys/passkey-statement";

// A domain behind a Ployz login sends a browser here, with the sign-in in the fragment. The visitor's passkey answers
// it, and the answer goes straight back to that domain. No Cloud sign-in: the Servers check the passkey themselves.
export const Route = createFileRoute("/login-gate")({
  staticData: { secret: true },
  head: () => ({ meta: [{ title: "Sign in" }, { name: "robots", content: "noindex" }] }),
  component: LoginGatePage,
});

type Read = { kind: "reading" } | { kind: "invalid" } | { kind: "place"; place: LoginPlace };

function LoginGatePage() {
  const [read, setRead] = useState<Read>({ kind: "reading" });
  useEffect(() => {
    const place = loginPlace(window.location.hash);
    setRead(place === null ? { kind: "invalid" } : { kind: "place", place });
  }, []);
  return (
    <main className="flex min-h-screen items-center justify-center bg-muted/40 px-4 py-12">
      {read.kind === "reading" ? null : (
        <Card className="w-full max-w-md">
          <CardContent className="flex flex-col items-center gap-6 pt-4 text-center">
            {read.kind === "invalid" ? <InvalidLink /> : <SignIn place={read.place} />}
          </CardContent>
        </Card>
      )}
    </main>
  );
}

const TILE = "flex size-14 items-center justify-center rounded-2xl border bg-background shadow-sm";

/** The app's tile joined to Ployz's, with a lock where they meet. */
function Handshake({ host }: { host: string }) {
  return (
    <div className="flex items-center" aria-hidden>
      <div className={`${TILE} text-2xl font-semibold`}>{host.charAt(0)}</div>
      <div className="relative flex w-20 items-center justify-center">
        <div className="absolute inset-x-1 border-t-2 border-dashed border-border" />
        <div className="relative flex size-7 items-center justify-center rounded-full border bg-background">
          <Lock className="size-3.5 text-muted-foreground" />
        </div>
      </div>
      <div className={TILE}>
        <PloyzMark className="size-8" decorative />
      </div>
    </div>
  );
}

function InvalidLink() {
  return (
    <>
      <div className={TILE} aria-hidden>
        <PloyzMark className="size-8" decorative />
      </div>
      <div className="flex flex-col gap-2">
        <h1 className="text-2xl font-semibold">This link isn't valid</h1>
        <p className="text-sm text-muted-foreground">Go back to the app and try again.</p>
      </div>
    </>
  );
}

function SignIn({ place }: { place: LoginPlace }) {
  const [signing, setSigning] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const sign = async () => {
    setSigning(true);
    setProblem(null);
    try {
      window.location.replace(callbackUrl(place, await approveLogin(place)));
    } catch (error) {
      const declined = passkeyDeclined(error);
      if (declined.problem.cancelled !== true) setProblem(declined.message);
      setSigning(false);
    }
  };
  return (
    <>
      <Handshake host={place.host} />
      <div className="flex flex-col gap-2">
        <h1 className="text-2xl font-semibold">Sign in with Ployz</h1>
        <p className="text-sm text-muted-foreground">
          <span className="font-mono text-foreground break-all">{place.host}</span> is private to your organization.
        </p>
      </div>
      <Button variant="ink" size="lg" className="w-full" disabled={signing} onClick={() => void sign()}>
        {signing ? <Spinner data-icon="inline-start" /> : <Fingerprint data-icon="inline-start" />}
        Authenticate
      </Button>
      {problem === null ? null : <p role="alert" className="text-sm text-destructive">{problem}</p>}
    </>
  );
}
