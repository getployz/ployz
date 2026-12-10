import { refusalFor } from "#/modules/organization/permissions";
import { useState, type ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import { Link, Navigate, useNavigate } from "@tanstack/react-router";
import { MoreHorizontalIcon } from "lucide-react";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { ConfirmableInput } from "#/components/store-write/confirmable-input";
import { useCommitHold } from "#/components/store-write/use-commit-hold";
import { Button } from "#/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { RelativeTime } from "#/components/relative-time";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { appliedQuery, environmentsQuery, useCachedStoreView, useStoreView } from "#/modules/config-store/store-view.queries";
import { appliedFrom } from "#/modules/config-store/store-applied";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { rememberProjectRename } from "#/modules/config-store/renamed-projects";
import { dnsLabelError } from "#/modules/config-store/store-services";
import { useRoleGate } from "#/modules/organization/members.queries";
import type { AskOrAllow, AskSetting, EnvironmentAsks } from "@ployz/sdk";
import { ASK_CHOICES, ASK_LABELS, AskOrAllowRow } from "#/modules/policy/ask-or-allow";
import { organizationAsksQueryOptions } from "#/modules/policy/asks.queries";
import { TRASH_DAYS } from "#/modules/config-store/store-trash";
import { StoreTeardownSection } from "./store-teardown-section";
import { StoreAutomaticDeploys } from "./store-automatic-deploys";
import { StoreRegionSection } from "./store-region-section";
import { ENVIRONMENT_INDEX_ROUTE_TO } from "#/lib/environment-routes";

type Place = { organizationSlug: string; projectSlug: string; environmentSlug: string };

export function StoreEnvironmentSettings({ organizationSlug, projectSlug, environmentSlug, onDeleted }: Place & { onDeleted?: () => void }) {
  const navigate = useNavigate();
  const writer = useStoreWriter(organizationSlug);
  const listing = useStoreView(organizationSlug, environmentsQuery(projectSlug));
  const ref = { project: projectSlug, environment: environmentSlug };
  const appliedView = useCachedStoreView(organizationSlug, appliedQuery(ref));
  // A Project deleted here or elsewhere opens Projects; any other refusal leaves the page empty.
  if (!listing.ok) return listing.refusal.code === "not_found" ? <Navigate to="/cloud/$organizationSlug/~" params={{ organizationSlug }} replace /> : null;
  const { environments } = listing.value;
  const environment = environments.find((row) => row.name === environmentSlug);
  const defaultEnvironment = environments.find((row) => row.default)?.name;
  const disabledReason = environment?.default
    ? `${environmentSlug} is ${projectSlug}'s default environment. Make another the default to delete it, or delete the project.`
    : undefined;
  const copiedFrom = environment?.copied_from ?? null;
  const applied = appliedView?.ok ? appliedView.value.applied : null;
  return (
    <>
    {copiedFrom !== null || applied !== null ? (
      <SettingsSection id="environment" title="Environment">
        {copiedFrom !== null ? (
          <SettingsRow label="Copied from" commit="none" control={environments.some((row) => row.name === copiedFrom)
            ? <Link to={ENVIRONMENT_INDEX_ROUTE_TO} params={{ organizationSlug, projectSlug, environmentSlug: copiedFrom }} className="underline underline-offset-4">{copiedFrom}</Link>
            : <span className="text-muted-foreground">{copiedFrom}</span>} />
        ) : null}
        {applied !== null ? (
          <SettingsRow label="ployz.ts" commit="none"
            hint={<><span className="font-mono">{appliedFrom(applied)}</span>{applied.by ? ` · ${applied.by}` : null} · <RelativeTime date={new Date(applied.at * 1000)} /></>}
            control={<DropdownMenu>
              <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label="ployz.ts actions" />}>
                <MoreHorizontalIcon />
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-auto">
                <DropdownMenuItem onClick={() => void writer.commit({ command: "forget_applied", environment: ref }).catch(() => undefined)}>
                  Stop using ployz.ts
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>} />
        ) : null}
      </SettingsSection>
    ) : null}
    {environment ? (
      <StoreApprovals organizationSlug={organizationSlug} projectSlug={projectSlug} environmentSlug={environmentSlug}
        saved={environment.asks} />
    ) : null}
    <StoreRegionSection organizationSlug={organizationSlug} projectSlug={projectSlug} environmentSlug={environmentSlug} />
    <StoreAutomaticDeploys organizationSlug={organizationSlug} projectSlug={projectSlug} environmentSlug={environmentSlug} />
    <StoreTeardownSection
      organizationSlug={organizationSlug}
      target={{ project: projectSlug, environment: environmentSlug }}
      environments={environments}
      name={environmentSlug}
      place={`${projectSlug}/${environmentSlug}`}
      title="Delete this environment"
      description={`It goes to Trash, where it's kept for ${TRASH_DAYS} days.`}
      actionLabel="Delete environment"
      disabledReason={disabledReason}
      headingId="environment-teardown-heading"
      // The project's Default Environment, which this isn't.
      onCompleted={() => onDeleted ? onDeleted() : void navigate(defaultEnvironment === undefined
        ? { to: "/cloud/$organizationSlug/~", params: { organizationSlug }, replace: true }
        : { to: ENVIRONMENT_INDEX_ROUTE_TO, params: { organizationSlug, projectSlug, environmentSlug: defaultEnvironment }, replace: true })}
    />
    </>
  );
}

function StoreApprovals({ organizationSlug, projectSlug, environmentSlug, saved }: Place & { saved: EnvironmentAsks }) {
  const writer = useStoreWriter(organizationSlug);
  const [agentDeploys, holdAgentDeploys] = useCommitHold<AskSetting>(saved.agent_deploys ?? "organization");
  const [destructiveDeploys, holdDestructiveDeploys] = useCommitHold<AskSetting>(saved.destructive_deploys ?? "organization");
  const gate = useRoleGate(organizationSlug, "environments:approvals", refusalFor("environments:approvals", "change this"));
  const { data: organization } = useQuery(organizationAsksQueryOptions(organizationSlug));
  const environment = { project: projectSlug, environment: environmentSlug };
  const choices = ["organization", ...ASK_CHOICES] as const;
  const labels = (followed: AskOrAllow | undefined) => ({
    organization: followed === undefined ? "Organization default" : `${ASK_LABELS[followed]} (organization)`,
    ...ASK_LABELS,
  });
  return (
    <SettingsSection id="approvals" title="Approvals" description="For agents. Your own deploys never ask.">
      <AskOrAllowRow id="agent-deploys" label="Agent deploys" hint="Any deploy an agent starts." value={agentDeploys}
        choices={choices} labels={labels(organization?.agentDeploys)} gate={gate}
        onChange={(next) => holdAgentDeploys(next, writer.commit({ command: "set_environment_asks", environment, agent_deploys: next }))} />
      <AskOrAllowRow id="destructive-deploys" label="Destructive deploys" hint="An agent's deploy or action that deletes a service or data."
        value={destructiveDeploys} choices={choices} labels={labels(organization?.destructiveDeploys)} gate={gate}
        onChange={(next) => holdDestructiveDeploys(next, writer.commit({ command: "set_environment_asks", environment, destructive_deploys: next }))} />
    </SettingsSection>
  );
}

/** A Project's name: one DNS label, as the Store checks it; renaming it changes its URLs. */
export function ProjectNameRow({ project, onRename }: { project: string; onRename: (name: string) => Promise<void> }) {
  const [draft, setDraft] = useState(project);
  const [saving, setSaving] = useState(false);
  const name = draft.trim();
  const error = name === project ? null : dnsLabelError(name);
  return (
    <SettingsRow
      label="Name"
      hint="Changes the project URL."
      commit="confirm"
      control={(
        <ConfirmableInput id="project-name" aria-label="Name" commit="check" value={draft} onValueChange={setDraft} error={error}
          disabled={saving} status={saving ? { phase: "saving" } : undefined}
          isDirty={!saving && draft !== project} onCancel={() => setDraft(project)}
          onConfirm={() => {
            if (name === project || error) return;
            setSaving(true);
            void onRename(name).finally(() => setSaving(false));
          }} />
      )}
    />
  );
}

/** A Project's settings over the Config Store: its name and Default Environment, then `children`, then deleting it. */
export function StoreProjectSettings({ organizationSlug, projectSlug, children }: Place & { children?: ReactNode }) {
  const navigate = useNavigate();
  const writer = useStoreWriter(organizationSlug);
  const listing = useStoreView(organizationSlug, environmentsQuery(projectSlug));
  const [defaultEnvironment, holdDefault] = useCommitHold(listing.ok ? listing.value.environments.find((row) => row.default)?.name ?? null : null);
  // The old name reads as not found once the Store has the rename, before the commit resolves.
  const [renaming, setRenaming] = useState(false);
  // A Project deleted here or elsewhere opens Projects; one renamed here opens under its new name; any other refusal leaves the page empty.
  if (!listing.ok) return listing.refusal.code === "not_found" && !renaming ? <Navigate to="/cloud/$organizationSlug/~" params={{ organizationSlug }} replace /> : null;
  const { environments } = listing.value;
  return (
    <div className="flex flex-col gap-6">
      <SettingsSection id="general" title="General">
        <ProjectNameRow project={projectSlug} onRename={(name) => {
          // Awaited: the page opens the renamed Project once the Store has it; a refusal toasts and stays here.
          // Replaced, not pushed: this entry's old name opens nothing. Earlier entries follow the rename through the Project route,
          // which reads the Projects view; the commit refreshes it because the breadcrumb shows it.
          setRenaming(true);
          return writer.commit({ command: "rename_project", project: projectSlug, name }).then(() => {
            rememberProjectRename(organizationSlug, projectSlug, name);
            return navigate({ to: ".", params: (params) => ({ ...params, projectSlug: name }), search: (prev) => prev, replace: true });
          }).catch(() => undefined).finally(() => setRenaming(false));
        }} />
        <SettingsRow
          label="Default environment"
          hint="Opens by default."
          commit="change"
          control={(
            <Select value={defaultEnvironment} onValueChange={(next) => {
              // Shown at once; a refusal toasts and the saved one shows again.
              if (next && next !== defaultEnvironment) {
                holdDefault(next, writer.commit({ command: "set_default_environment", environment: { project: projectSlug, environment: next } }));
              }
            }}>
              <SelectTrigger id="default-environment" aria-label="Default environment">
                <SelectValue>{defaultEnvironment}</SelectValue>
              </SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  {environments.map((environment) => (
                    <SelectItem key={environment.id} value={environment.name} label={environment.name}>{environment.name}</SelectItem>
                  ))}
                </SelectGroup>
              </SelectContent>
            </Select>
          )}
        />
      </SettingsSection>
      {children}
      <StoreTeardownSection
        organizationSlug={organizationSlug}
        target={{ project: projectSlug, environment: null }}
        environments={environments}
        name={projectSlug}
        place={projectSlug}
        title="Delete this project"
        description={`It goes to Trash with its environments, where it's kept for ${TRASH_DAYS} days.`}
        actionLabel="Delete project"
        headingId="project-teardown-heading"
        onCompleted={() => void navigate({ to: "/cloud/$organizationSlug/~", params: { organizationSlug }, replace: true })}
      />
    </div>
  );
}
