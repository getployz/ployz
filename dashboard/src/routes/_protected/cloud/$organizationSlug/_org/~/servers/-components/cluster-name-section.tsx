import { useState } from "react";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { RowWarning } from "#/components/settings/row-warning";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Spinner } from "#/components/ui/spinner";
import { type ClusterNameView, clusterNameProblem, defaultClusterName } from "#/modules/cluster-name/cluster-name";
import { useClusterName } from "#/modules/cluster-name/cluster-name.hooks";
import { useMemberGate } from "#/modules/organization/members.queries";

export function ClusterNameSection({ organizationSlug }: { organizationSlug: string }) {
  const { view, rename } = useClusterName(organizationSlug);
  const [draft, setDraft] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  const editable = useMemberGate(organizationSlug, "servers:operate").allowed;
  return (
    <SettingsSection id="cluster" title="Cluster">
      {draft === null ? (
        <SettingsRow
          label="Name"
          hint={hintOf(view)}
          commit="none"
          control={(
            <>
              {view.name === null ? <span className="text-sm text-muted-foreground">Not set</span> : <span className="font-mono text-sm break-all">{view.name}</span>}
              {view.state === "applying" ? <Spinner className="text-muted-foreground" /> : null}
              {editable ? (
                <Button type="button" variant="outline" size="sm" disabled={view.state === "applying"}
                  onClick={() => setDraft(view.name ?? defaultClusterName(organizationSlug))}>Edit</Button>
              ) : null}
            </>
          )}
        >
          <ClusterNameWarning view={view} />
        </SettingsRow>
      ) : (
        <ClusterNameForm current={view.name} draft={draft} onDraft={setDraft} onCancel={() => setDraft(null)} onSave={setConfirming} />
      )}
      {confirming === null ? null : (
        <ConfirmDialog
          open
          onOpenChange={(open) => {
            if (!open) setConfirming(null);
          }}
          title="Rename the cluster?"
          description={<RenameConsequence from={view.name} to={confirming} />}
          actionLabel="Rename"
          onConfirm={() => {
            rename(confirming);
            setConfirming(null);
            setDraft(null);
          }}
        />
      )}
    </SettingsSection>
  );
}

const suffixOf = (name: string) => `.${name}.ployz.internal`;

function ClusterNameWarning({ view }: { view: ClusterNameView }) {
  switch (view.state) {
    case "waiting": return <RowWarning>No server has picked this up yet. It applies when one is back online.</RowWarning>;
    case "refused": return <RowWarning>Not applied: {view.refusal}</RowWarning>;
    case "current":
    case "applying":
    case "unset": return null;
  }
}

function hintOf(view: ClusterNameView) {
  return view.state === "unset" || view.state === "refused"
    ? undefined
    : <>Private addresses end in <span className="font-mono break-all">{suffixOf(view.name)}</span>.</>;
}

function RenameConsequence({ from, to }: { from: string | null; to: string }) {
  if (from === null) return <p>Private addresses end in <span className="font-mono break-all">{suffixOf(to)}</span>.</p>;
  return (
    <div className="flex flex-col gap-4">
      <p className="font-mono break-words text-foreground">{suffixOf(from)} → {suffixOf(to)}</p>
      <p>Long private addresses change, and the old ones stop working within a minute. Short <span className="font-mono">.internal</span> names and IPs keep working.</p>
    </div>
  );
}

function ClusterNameForm({ current, draft, onDraft, onCancel, onSave }: {
  current: string | null;
  draft: string;
  onDraft: (draft: string) => void;
  onCancel: () => void;
  onSave: (name: string) => void;
}) {
  const problem = clusterNameProblem(draft);
  const savable = problem === null && draft !== current;
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        if (savable) onSave(draft);
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape") onCancel();
      }}
    >
      <SettingsRow
        label="Name"
        commit="form"
        control={(
          <div className="flex w-full gap-2">
            <Input aria-label="Cluster name" value={draft} autoFocus spellCheck={false} autoComplete="off" aria-invalid={problem !== null}
              aria-describedby={problem === null ? undefined : "cluster-name-problem"} className="font-mono" onChange={(event) => onDraft(event.target.value)} />
            <Button type="submit" size="sm" disabled={!savable}>Save</Button>
            <Button type="button" size="sm" variant="ghost" onClick={onCancel}>Cancel</Button>
          </div>
        )}
      >
        {problem === null ? null : <p id="cluster-name-problem" className="text-sm text-destructive">{problem}</p>}
      </SettingsRow>
    </form>
  );
}
