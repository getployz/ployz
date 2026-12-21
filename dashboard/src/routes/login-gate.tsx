import { useEffect, useState } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { PloyzMark } from "#/components/icons/ployz-logo";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { approveLogin, callbackUrl, type LoginPlace, loginPlace } from "#/modules/login-gate/login-gate";
import { passkeyDeclined } from "#/modules/passkeys/passkey-statement";

// A Server's sign-in page sends visitors of a domain behind a Ployz login here, with the sign-in in the fragment. The
// visitor's passkey answers it, and the answer goes straight back to that domain. No Cloud sign-in: the Servers check
// the passkey themselves.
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
    <main className="flex min-h-screen items-center justify-center px-4 py-12">
      <div className="flex w-full max-w-sm flex-col gap-6">
        <PloyzMark className="size-11" decorative />
        {read.kind === "reading" ? null : read.kind === "invalid" ? <InvalidLink /> : <SignIn place={read.place} />}
      </div>
    </main>
  );
}

function InvalidLink() {
  return (
    <div className="flex flex-col gap-1">
      <h1 className="text-2xl font-semibold">This link isn't valid</h1>
      <p className="text-sm text-muted-foreground">Go back to the app and choose Continue with Ployz again.</p>
    </div>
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
      <div className="flex flex-col gap-1">
        <h1 className="text-2xl font-semibold">Sign in to <span className="font-mono">{place.host}</span></h1>
        <p className="text-sm text-muted-foreground">Use a passkey your Servers trust.</p>
      </div>
      <Button className="w-full" disabled={signing} onClick={() => void sign()}>
        {signing ? <Spinner data-icon="inline-start" /> : null}
        Continue with passkey
      </Button>
      {problem === null ? null : <p role="alert" className="text-sm text-destructive">{problem}</p>}
    </>
  );
}
