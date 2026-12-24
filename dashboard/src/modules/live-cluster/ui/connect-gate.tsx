import { ServerIcon } from "lucide-react";
import type { ReactNode } from "react";
import { Button } from "#/components/ui/button";
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "#/components/ui/empty";
import { Spinner } from "#/components/ui/spinner";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { useLiveCluster } from "../live-cluster-provider";

/**
 * What shows in place of a page that reads the Servers until this visit connects. Each visit asks the person's passkey
 * again: the key it approves lives in this page's memory for {@link VISIT_MS}.
 */
export function ConnectGate({ locked, children }: {
  /** What this page can show from Cloud alone, under the ask to connect. */
  locked?: ReactNode;
  children: ReactNode;
}) {
  const { state, connect, organizationSlug } = useLiveCluster();
  if (state.kind === "open") return children;
  return (
    <div className="flex h-full flex-col items-center gap-6 overflow-y-auto p-6">
      <Empty className="my-auto flex-none">
        <EmptyHeader>
          <EmptyMedia variant="icon"><ServerIcon /></EmptyMedia>
          <EmptyTitle>{state.kind === "no_servers" ? "No servers yet" : "Connect to your servers"}</EmptyTitle>
          <EmptyDescription>
            {state.kind === "no_servers"
              ? "Add a server to see what runs here."
              : "Approve this browser for 15 minutes with your passkey. It deploys only what you sign."}
          </EmptyDescription>
        </EmptyHeader>
        {state.kind === "no_servers" ? null : (
          <EmptyContent>
            <Button disabled={state.kind === "approving"} onClick={connect}>
              {state.kind === "approving" ? <Spinner data-icon="inline-start" /> : null}
              Connect with passkey
            </Button>
            {state.kind === "failed" ? <ProblemAlert problem={state.problem} organizationSlug={organizationSlug} from="deploy" /> : null}
          </EmptyContent>
        )}
      </Empty>
      {state.kind === "no_servers" ? null : locked}
    </div>
  );
}
