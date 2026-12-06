import type { NamedRegion, OwnedNamespace } from "@ployz/sdk";
import { useEffect, useState } from "react";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { ConfirmableInput } from "#/components/store-write/confirmable-input";
import { Spinner } from "#/components/ui/spinner";
import { Select, SelectContent, SelectGroup, SelectItem, SelectSeparator, SelectTrigger, SelectValue } from "#/components/ui/select";
import { leavingServer, placedServices, unreadEnvironments } from "#/modules/machines/server-move";
import { useServerPolicy } from "#/modules/machines/server-policy.hooks";
import { regionName, regionOf } from "#/modules/machines/server-regions";
import { regionLabels } from "#/modules/machines/server-region-rules";
import { useOwnedNamespaces } from "#/modules/config-store/store-namespaces.hooks";
import { nameNotSaved, useNameRegion, useNewRegions } from "#/modules/machines/server-regions.hooks";
import { needsAttention, serverStatus } from "#/modules/machines/server-status";
import type { RoleGate } from "#/modules/organization/members.queries";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";
import { MoveServerDialog } from "./move-server-dialog";
import { PolicyStalled } from "./policy-stalled";
import { ServerPoolRow } from "./server-pool-row";

const NEW_REGION = "new region";

type Move = { readonly region: string; readonly created: NamedRegion | null };

export function ServerRegionSection({ machine, machines, services, regions, organizationSlug, gate }: {
  machine: RuntimeMachineRecord;
  machines: readonly RuntimeMachineRecord[];
  /** What runs on this Server. */
  services: readonly { readonly identity: string; readonly name: string; readonly namespace: string | null }[];
  /** Undefined until the region names arrive. */
  regions: readonly NamedRegion[] | undefined;
  organizationSlug: string;
  gate: RoleGate;
}) {
  const policy = useServerPolicy(machine, organizationSlug, "region");
  const nameRegion = useNameRegion(organizationSlug);
  const owned = useOwnedNamespaces(organizationSlug);
  const [naming, setNaming] = useState(false);
  const [draft, setDraft] = useState("");
  const [confirming, setConfirming] = useState(false);
  const [moving, setMoving] = useState<Move | null>(null);
  const [refused, setRefused] = useState(false);
  const labels = regionLabels(machines);
  const check = useNewRegions(organizationSlug, naming ? [draft] : [], labels)(draft);
  const choices = regions ?? [];
  const label = policy.region;
  const held = owned.shown.kind === "reading" ? "Reading what runs here…"
    : owned.shown.kind === "failed" ? "Couldn’t read what runs here. Reload to change the region." : null;
  const shown = owned.shown.kind === "read" ? owned.shown.namespaces : null;

  const servers = machines.map((other) => ({
    id: other.id, name: other.name, region: other.region, acceptsServices: other.acceptsServices, reachable: !needsAttention(serverStatus(other)),
  }));
  const leaving = (namespaces: readonly OwnedNamespace[], region: string) => {
    const placed = placedServices(services, namespaces);
    return { rows: leavingServer(machine.id, region, placed, servers), unread: unreadEnvironments(placed) };
  };
  const said = (told: ReturnType<typeof leaving>) => JSON.stringify([
    told.rows.map((row) => [row.key, row.name, row.environment, row.next === "moves" ? [row.to, row.searched] : row.empty]),
    told.unread,
  ]);
  /** What runs here as the read holds it when called, which a render can be behind. Null unless that answer is current. */
  const current = () => {
    const now = owned.now();
    return now.kind === "read" ? now.namespaces : null;
  };
  const send = ({ region, created }: Move) => {
    policy.request({ region });
    if (created !== null) nameRegion(created, labels, true).catch((error) => nameNotSaved(created, error));
  };
  const change = (move: Move) => {
    const namespaces = current();
    if (namespaces === null) return false;
    const told = leaving(namespaces, move.region);
    if (told.rows.length + told.unread.length > 0) setMoving(move);
    else send(move);
    return true;
  };
  const confirmMove = () => {
    const namespaces = current();
    if (moving === null || namespaces === null || shown === null) return;
    if (said(leaving(namespaces, moving.region)) !== said(leaving(shown, moving.region))) return;
    send(moving);
    setMoving(null);
  };
  const choose = (value: string | null) => {
    if (value === null) return;
    if (value === NEW_REGION) {
      setRefused(false);
      setNaming(true);
      return;
    }
    setRefused(value !== label && !change({ region: value, created: null }));
  };
  const stopNaming = () => {
    setNaming(false);
    setDraft("");
    setConfirming(false);
  };
  const create = check.kind === "new" ? { key: check.key, name: draft.trim() } : null;
  const createIn = (region: NamedRegion) => {
    if (change({ region: region.key, created: region })) stopNaming();
    else setConfirming(false);
  };
  const told = moving === null || shown === null ? null : leaving(shown, moving.region);

  useEffect(() => {
    if (confirming && create !== null) createIn(create);
  }, [confirming, create?.key]);

  return (
    <SettingsSection id="server-region" title="Placement">
      <SettingsRow
        label="Region"
        hint={held ?? (refused ? "What runs here was being read. Pick the region again." : undefined)}
        commit={naming ? "confirm" : "change"}
        control={naming ? (
          <ConfirmableInput
            aria-label="New region"
            placeholder="Sydney"
            autoFocus
            commit="check"
            value={draft}
            onValueChange={(value) => {
              setDraft(value);
              setConfirming(false);
            }}
            isDirty={draft.trim() !== ""}
            error={check.kind === "refused" && draft.trim() !== "" ? check.message : null}
            onConfirm={() => (create === null ? setConfirming(true) : createIn(create))}
            onCancel={stopNaming}
            onBlur={() => { if (draft === "") stopNaming(); }}
          />
        ) : (
          <Select disabled={!gate.allowed || held !== null || policy.applying} value={regionOf(label, choices)?.key ?? label} onValueChange={choose}>
            <SelectTrigger aria-label="Region" title={gate.reason}>
              <SelectValue>{regionName(label, regions)}</SelectValue>
              {policy.applying ? <Spinner className="ml-auto" /> : null}
            </SelectTrigger>
            <SelectContent>
              <SelectGroup>
                {choices.map((region) => (
                  <SelectItem key={region.key} value={region.key} label={region.name}>{region.name}</SelectItem>
                ))}
                {choices.length > 0 ? <SelectSeparator /> : null}
                <SelectItem value={NEW_REGION} label="New region…">New region…</SelectItem>
              </SelectGroup>
            </SelectContent>
          </Select>
        )}
      >
        {policy.stalled ? <PolicyStalled machine={machine} onRetry={policy.retry} /> : null}
      </SettingsRow>
      <ServerPoolRow machine={machine} machines={machines} organizationSlug={organizationSlug} gate={gate} />
      <MoveServerDialog
        serverName={machine.name}
        regionName={moving === null ? "" : moving.created?.name ?? regionName(moving.region, regions) ?? moving.region}
        rows={told?.rows ?? []}
        unread={told?.unread ?? []}
        holdReason={held}
        regions={regions}
        open={moving !== null}
        onOpenChange={(open) => { if (!open) setMoving(null); }}
        onConfirm={confirmMove}
      />
    </SettingsSection>
  );
}
