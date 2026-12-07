import { Link, useNavigate } from "@tanstack/react-router";
import { toast } from "sonner";
import { UntrustedPasskeyNext } from "./ask-trust";
import { PasskeyDeclined } from "./passkey-statement";
import type { PasskeyTrouble, Problem, SecurityFrom } from "./passkey-trouble";

const NEXT = {
  unanswered: "If it's on another device, use that device, or add a passkey here.",
  untrusted: "Security shows how to approve it.",
} satisfies Record<PasskeyTrouble, string>;

const RECOVER = "Run sudo ployz recover, then deploy again.";

const serversLink = (organizationSlug: string) => ({ to: "/cloud/$organizationSlug/~/servers", params: { organizationSlug } }) as const;

const securityLink = (organizationSlug: string, from: SecurityFrom) =>
  ({ to: "/cloud/$organizationSlug/~/security", params: { organizationSlug }, search: { from }, hash: "passkeys" }) as const;

type Where = { readonly organizationSlug: string; readonly from: SecurityFrom };

export function SecurityHint({ passkey, organizationSlug, from }: Where & { passkey: PasskeyTrouble }) {
  return (
    <p className="text-sm text-muted-foreground">
      {NEXT[passkey]}{" "}
      <Link {...securityLink(organizationSlug, from)} className="text-foreground underline underline-offset-4">Open Security</Link>
    </p>
  );
}

export function ProblemAlert({ problem, ...where }: Where & { problem: Problem }) {
  if (problem.cancelled === true) return null;
  return (
    <div role="alert" className="flex flex-col gap-0.5">
      <p className="text-sm text-destructive">{problem.message}</p>
      {problem.passkey === undefined ? null : <SecurityHint passkey={problem.passkey} {...where} />}
      {problem.passkey === "untrusted" ? <UntrustedPasskeyNext organizationSlug={where.organizationSlug} /> : null}
      {problem.recover === true && (
        <p className="text-sm text-muted-foreground">
          {RECOVER}{" "}
          <Link {...serversLink(where.organizationSlug)} className="text-foreground underline underline-offset-4">Open Servers</Link>
        </p>
      )}
    </div>
  );
}

/** For a dialog's `failed`: a passkey's trouble with its way on, and nothing at all for a cancelled identity step. */
export const passkeyFailure = (where: Where) => (error: Error) =>
  error instanceof PasskeyDeclined ? <ProblemAlert problem={error.problem} {...where} /> : undefined;

export function useProblemToast(organizationSlug: string, from: SecurityFrom) {
  const navigate = useNavigate();
  return (problem: Problem, suffix = "") => {
    if (problem.cancelled === true) return;
    if (problem.recover === true) {
      return toast.error(`${problem.message}${suffix}`, {
        description: RECOVER,
        action: { label: "Open Servers", onClick: () => void navigate(serversLink(organizationSlug)) },
      });
    }
    if (problem.passkey === undefined) return toast.error(`${problem.message}${suffix}`);
    return toast.error(`${problem.message}${suffix}`, {
      description: NEXT[problem.passkey],
      action: { label: "Open Security", onClick: () => void navigate(securityLink(organizationSlug, from)) },
    });
  };
}
