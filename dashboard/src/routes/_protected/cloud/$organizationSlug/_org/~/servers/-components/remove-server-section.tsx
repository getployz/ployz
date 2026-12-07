import type { Signed } from "@ployz/sdk";
import { useRef, useState, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useStillHere } from "#/hooks/use-still-here";
import { Trash2Icon, UnplugIcon } from "lucide-react";
import { toast } from "sonner";
import { DeletionDialog } from "#/components/deletion-dialog";
import { type DeletionItem } from "#/modules/config-store/deletion";
import { Button } from "#/components/ui/button";
import { ForgetServersDialog } from "../../../-components/forget-servers-dialog";
import { AskedForApproval } from "#/components/asked-for-approval";
import {
  askServerRemovalServerFn,
  enqueueMachineRemoveServerFn,
  forgetServerServerFn,
  loadMachineDataLossServerFn,
} from "#/modules/machines/machine-removal.functions";
import { withMissingDataLossIdentities, type DataLossList } from "#/modules/runtime/data-loss-confirm";
import type { LostVolumeName } from "#/modules/machines/server-operations.server";
import { removedToast } from "./removed-toast";
import { waitForMachineRemoveAttempt } from "#/modules/machines/machine-removal.queries";
import { removeInSession, signRemovalInOrganization } from "#/modules/machines/removal-approval";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import { serverDistrust } from "#/modules/passkeys/kept-answer";
import { passkeyFailure } from "#/modules/passkeys/passkey-problem";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";
import type { RoleGate } from "#/modules/organization/members.queries";
import { RowWarning } from "#/components/settings/row-warning";
import { SettingsDanger, SettingsSection } from "#/components/settings/settings-section";
import { listNames, plural } from "#/lib/plural";
import type { RemoveHint } from "#/modules/machines/server-drain-view";
import { useClusterReleased } from "#/providers/runtime-provider";

const approvalText = (signed: Signed | null) => signed === null ? undefined : JSON.stringify(signed);

/** Each lost Docker volume by Docker name, and the name Cloud found for it. */
const lostVolumes = (rust: DataLossList["rust"], names: readonly LostVolumeName[]) =>
  rust.map(({ id }) => ({ docker: id.name, name: names.find(({ docker }) => docker === id.name)?.name ?? id.name }));

/** Each lost Docker volume by the name Cloud found for it; one found since, by its Docker name. */
const volumes = (rust: DataLossList["rust"], names: readonly LostVolumeName[]) => rust.map(({ id }): DeletionItem => {
  const named = names.find(({ docker }) => docker === id.name);
  return { kind: "volume", name: named?.name ?? id.name, detail: named?.detail };
});

/**
 * Removing a Server takes it out of the cluster and revokes its keys; Ployz never touches the Server itself, and the
 * Volumes only it holds are lost. With the `last` one Cloud lets go of the cluster: Deploy asks for a server until one is
 * added. It waits on the runtime, and once the Server is gone the page returns to Servers. An `offline` Server is
 * forgotten: by another Server, or with Forget Servers when it is the last.
 */
export function RemoveServerSection({ machine, organizationSlug, last, offline, hint, gate }: {
  machine: RuntimeMachineRecord; organizationSlug: string; last: boolean; offline: boolean;
  /** Whether your role may remove Servers. */
  gate: RoleGate;
  /** What still runs here, and the Drain button that would move it. */
  hint: ReactNode;
}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const owner = useSessionOwner(organizationSlug);
  const [open, setOpen] = useState(false);
  const markHere = useStillHere();
  const clusterReleased = useClusterReleased();
  const abortRef = useRef<AbortController | null>(null);
  const namesRef = useRef<readonly LostVolumeName[]>([]);
  const [asked, setAsked] = useState<string | null>(null);
  const asks = !gate.allowed && !last;

  const load = async () => {
    const { rust, names } = await loadMachineDataLossServerFn({
      data: { organizationSlug, machineId: machine.id },
    });
    namesRef.current = names;
    return { items: volumes(rust, names), evidence: rust };
  };

  function onOpenChange(next: boolean) {
    if (!next) abortRef.current?.abort();
    setOpen(next);
  }

  return (
    <>
    <SettingsSection id="remove-server" title="Danger">
      {offline ? last
        ? <ForgetLastServerRow machine={machine} organizationSlug={organizationSlug} gate={gate} />
        : <ForgetServerRow machine={machine} organizationSlug={organizationSlug} gate={gate} /> : <SettingsDanger
        label={`Remove ${machine.name}`}
        hint={last
          ? "Remove your only server. Nothing deploys until you add another."
          : "Remove this server from your cluster."}
        action={
          <Button variant="destructive" disabled={!gate.allowed && !asks} title={asks ? undefined : gate.reason} onClick={() => onOpenChange(true)}>
            <Trash2Icon data-icon="inline-start" />
            Remove server
          </Button>
        }
      >
        {hint}
      </SettingsDanger>}
    </SettingsSection>
      <DeletionDialog
        open={open}
        onOpenChange={onOpenChange}
        title={`Remove ${machine.name}?`}
        place={machine.name}
        confirmLabel={asks ? "Ask to approve" : "Remove"}
        pendingLabel={asks ? "Asking…" : "Removing…"}
        failed={passkeyFailure({ organizationSlug, from: "server" })}
        note={asks ? gate.reason : undefined}
        sentence={(items) => <>
          {machine.name} leaves your cluster.
          {items.length === 0 ? null : <> These volumes are only on {machine.name} and <span className="text-destructive">will be lost</span>:</>}
          {last ? " Nothing deploys until you add another server." : null}
        </>}
        callbacks={asks ? {
          load,
          confirm: async (identities) => {
            const { url } = await askServerRemovalServerFn({ data: { organizationSlug, machineId: machine.id, confirmDataLoss: identities } });
            setAsked(url);
          },
        } : {
          load,
          approve: async (identities) => {
            const signed = last ? null : await signRemovalInOrganization(queryClient, organizationSlug, machine.id, undefined, owner);
            return async () => {
              abortRef.current?.abort();
              const abort = new AbortController();
              abortRef.current = abort;
              // Leaving the page stops the wait too, checked once the enqueue returns and after every poll. It's the location,
              // not the mount: this section unmounts once the Server leaves the runtime, and that user should still land on Servers.
              const stillHere = markHere();
              const result = await removeInSession(owner, signed, async (approval) => {
                const queued = await enqueueMachineRemoveServerFn({ data: { organizationSlug, machineId: machine.id, confirmDataLoss: identities, approval: approvalText(approval) } });
                return waitForMachineRemoveAttempt(queryClient, organizationSlug, queued.id,
                  () => abort.signal.aborted || !stillHere()).catch((error) => { throw serverDistrust(error); });
              }, () => signRemovalInOrganization(queryClient, organizationSlug, machine.id));
              if (result === "aborted") return;
              if ("release" in result) {
                if (result.release.kind === "released") clusterReleased();
                const { warning, message } = removedToast(machine.name, result);
                if (warning) toast.warning(message);
                else toast(message);
                void navigate({ to: "/cloud/$organizationSlug/~/servers", params: { organizationSlug } });
                return;
              }
              const { rust } = withMissingDataLossIdentities({ rust: identities, cloud: [] }, result.missing);
              return { items: volumes(rust, namesRef.current), evidence: rust };
            };
          },
        }}
      />
      <AskedForApproval url={asked} onClose={() => setAsked(null)} />
  </>
  );
}

/** No other Server is left to forget the last one, so Forget Servers forgets the Cluster with it. */
function ForgetLastServerRow({ machine, organizationSlug, gate }: { machine: RuntimeMachineRecord; organizationSlug: string; gate: RoleGate }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <SettingsDanger
        label={`Forget ${machine.name}`}
        hint="Remove your only server. Your projects and settings stay."
        action={
          <Button variant="destructive" disabled={!gate.allowed} title={gate.reason} onClick={() => setOpen(true)}>
            <UnplugIcon data-icon="inline-start" />
            Forget server
          </Button>
        }
      />
      <ForgetServersDialog organizationSlug={organizationSlug} open={open} onOpenChange={setOpen} />
    </>
  );
}

/**
 * Forgetting takes a Server that is gone for good out of the cluster, then waits on the removal.
 * A Server that doesn't answer can't always list its volumes, so an empty list still says some may be lost.
 */
function ForgetServerRow({ machine, organizationSlug, gate }: { machine: RuntimeMachineRecord; organizationSlug: string; gate: RoleGate }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const owner = useSessionOwner(organizationSlug);
  const markHere = useStillHere();
  const [open, setOpen] = useState(false);
  const [asked, setAsked] = useState<string | null>(null);
  const asks = !gate.allowed;

  // Often nothing: a Server that doesn't answer lists no volumes.
  const load = async () => {
    const lost = await loadMachineDataLossServerFn({ data: { organizationSlug, machineId: machine.id } })
      .then(({ rust, names }) => lostVolumes(rust, names), () => []);
    return { items: lost.map(({ name }): DeletionItem => ({ kind: "volume", name })), evidence: lost };
  };

  const approve = async () => {
    const signed = await signRemovalInOrganization(queryClient, organizationSlug, machine.id, undefined, owner);
    return async () => {
      const stillHere = markHere();
      const result = await removeInSession(owner, signed, async (approval) => {
        const answer = await forgetServerServerFn({ data: { organizationSlug, machineId: machine.id, requestId: crypto.randomUUID(), approval: approvalText(approval) } });
        return waitForMachineRemoveAttempt(queryClient, organizationSlug, answer.id, () => !stillHere())
          .catch((error) => { throw serverDistrust(error); });
      }, () => signRemovalInOrganization(queryClient, organizationSlug, machine.id));
      if (result === "aborted") return;
      if ("missing" in result) throw new Error(`${machine.name} changed while it was being forgotten. Try again.`);
      toast(`${machine.name} forgotten`);
      void navigate({ to: "/cloud/$organizationSlug/~/servers", params: { organizationSlug } });
    };
  };

  return (
    <>
      <SettingsDanger
        label={`Forget ${machine.name}`}
        hint="Remove this offline server from your cluster."
        action={
          <Button variant="destructive" onClick={() => setOpen(true)}>
            <UnplugIcon data-icon="inline-start" />
            Forget server
          </Button>
        }
      />
      <DeletionDialog
        open={open}
        onOpenChange={setOpen}
        title={`Forget ${machine.name}?`}
        place={machine.name}
        confirmLabel={asks ? "Ask to approve" : "Forget"}
        pendingLabel={asks ? "Asking…" : "Forgetting…"}
        failed={passkeyFailure({ organizationSlug, from: "server" })}
        note={asks ? gate.reason : undefined}
        sentence={(items) => <>
          {machine.name} leaves your cluster.{" "}
          {items.length === 0
            ? <>Any volumes only on {machine.name} <span className="text-destructive">will be lost</span>.</>
            : <>These volumes are only on {machine.name} and <span className="text-destructive">will be lost</span>:</>}
        </>}
        callbacks={asks ? {
          load,
          confirm: async () => {
            const { url } = await askServerRemovalServerFn({ data: { organizationSlug, machineId: machine.id, confirmDataLoss: null } });
            setAsked(url);
          },
        } : { load, approve }}
      />
      <AskedForApproval url={asked} onClose={() => setAsked(null)} />
    </>
  );
}

/**
 * While Containers remain here, Remove suggests draining first. When the latest Drain left only Services whose data
 * is on this Server, draining again won't move them, so it says why instead. Services no Project owns get their own
 * line: a Drain leaves them.
 */
export function RemoveServerHint({ hint, drainButton }: { hint: RemoveHint; drainButton: ReactNode }) {
  return (
    <>
      <DrainableHint hint={hint} drainButton={drainButton} />
      {hint.unowned.length === 0 ? null : (
        <RowWarning>
          {listNames([...hint.unowned])} still {hint.unowned.length === 1 ? "runs" : "run"} here. No project owns{" "}
          {hint.unowned.length === 1 ? "it" : "them"}, so Drain leaves {hint.unowned.length === 1 ? "it" : "them"}.
        </RowWarning>
      )}
    </>
  );
}

function DrainableHint({ hint, drainButton }: { hint: RemoveHint; drainButton: ReactNode }) {
  switch (hint.kind) {
    case "none":
      return null;
    case "pinned": {
      const one = hint.names.length === 1;
      return (
        <RowWarning>
          {listNames([...hint.names])} still {one ? "runs" : "run"} here. {one ? "Its volume is" : "Their volumes are"} on this server.
        </RowWarning>
      );
    }
    case "drain":
      return (
        <RowWarning action={drainButton}>
          {plural(hint.count, "service")} still {hint.count === 1 ? "runs" : "run"} here. Drain first to move them.
        </RowWarning>
      );
  }
}
