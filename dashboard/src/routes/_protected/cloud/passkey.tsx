import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { Schema } from "effect";
import { KeyRoundIcon, LogOutIcon } from "lucide-react";
import { useSignOut } from "#/auth/auth.hooks";
import { PloyzMark } from "#/components/icons/ployz-logo";
import { Button } from "#/components/ui/button";
import { buttonVariants } from "#/components/ui/button-variants";
import { Spinner } from "#/components/ui/spinner";
import { AddPasskeyFailed } from "#/modules/passkeys/add-passkey-failed";
import { carriedIntent, IntentSearch } from "#/modules/onboarding/intent";
import { onward, requireNoPasskey } from "#/modules/passkeys/passkeys.route-data";
import { useAddPasskey } from "#/modules/passkeys/use-add-passkey";

/**
 * A passkey comes before any Organization. Every Organization page sends a member here until they have one, and this
 * page sends them on once they do.
 */
export const Route = createFileRoute("/_protected/cloud/passkey")({
  validateSearch: Schema.toStandardSchemaV1(IntentSearch),
  loaderDeps: ({ search }) => ({ intent: carriedIntent(search) }),
  loader: ({ context, deps }) => requireNoPasskey(context, deps.intent),
  component: PasskeyPage,
});

const REASONS = [
  { title: "Your servers trust it, not Ployz Cloud", description: "Without your passkey, nobody can add a server or get your secrets out, not even Ployz." },
  { title: "It never leaves your device", description: "It lives in your password manager, phone or security key. Ployz only keeps its public half." },
  { title: "One passkey for every organization", description: "Add it once. Each organization's servers decide whether they trust it." },
] as const;

function PasskeyPage() {
  const navigate = useNavigate();
  const intent = Route.useSearch();
  const signOut = useSignOut();
  const { add, failure } = useAddPasskey({ onAdded: () => void navigate(onward(intent)) });
  return (
    <div className="flex min-h-dvh flex-col">
      <header className="flex h-12 shrink-0 items-center justify-between gap-2 border-b px-3 md:px-4">
        <Link to="/" aria-label="Ployz" title="Ployz" className={buttonVariants({ variant: "ghost", size: "icon-lg" })}>
          <PloyzMark decorative className="size-7" />
        </Link>
        <Button variant="ghost" size="sm" onClick={() => void signOut()}>
          <LogOutIcon data-icon="inline-start" />
          Sign out
        </Button>
      </header>
      <main className="mx-auto flex w-full max-w-lg flex-1 flex-col justify-center gap-8 p-6">
        <div className="flex flex-col gap-3">
          <span className="flex size-10 items-center justify-center rounded-lg border">
            <KeyRoundIcon className="size-5" />
          </span>
          <h1 className="text-2xl font-semibold">Add a passkey</h1>
          <p className="text-muted-foreground">Your passkey approves every change to your servers. Ployz Cloud can't reach your data without it.</p>
        </div>
        <ul className="flex flex-col gap-4">
          {REASONS.map((reason) => (
            <li key={reason.title} className="flex flex-col gap-0.5">
              <span className="font-medium">{reason.title}</span>
              <span className="text-sm text-muted-foreground">{reason.description}</span>
            </li>
          ))}
        </ul>
        <div className="flex flex-col gap-3">
          <Button size="lg" disabled={add.isPending} onClick={() => add.mutate()}>
            {add.isPending ? <Spinner data-icon="inline-start" /> : null}
            Add passkey
          </Button>
          {failure === null ? null : <AddPasskeyFailed message={failure} />}
        </div>
      </main>
    </div>
  );
}
