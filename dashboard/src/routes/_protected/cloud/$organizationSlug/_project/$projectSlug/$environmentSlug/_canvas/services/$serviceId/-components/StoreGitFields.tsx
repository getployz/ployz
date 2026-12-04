import { refusalFor } from "#/modules/organization/permissions";
import { useDeferredValue, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Command as CommandPrimitive } from "cmdk";
import { GitBranchIcon, GitCommitHorizontalIcon } from "lucide-react";
import type { EnvironmentRef, ServiceSettingChange } from "@ployz/sdk";
import { GitBranchSelectorDialog } from "#/routes/_protected/cloud/$organizationSlug/_project/-components/service-create/service-source-selector";
import { Button } from "#/components/ui/button";
import { SettingsRow } from "#/components/settings/settings-section";
import { Select, SelectContent, SelectGroup, SelectItem, SelectSeparator, SelectTrigger, SelectValue } from "#/components/ui/select";
import { serviceSetting } from "#/modules/config-store/catalog";
import { changedProps, settingText } from "#/modules/config-store/store-services";
import { prPlansQuery } from "#/modules/config-store/store-pull-requests";
import { useCachedStoreView } from "#/modules/config-store/store-view.queries";
import type { Write } from "#/modules/config-store/store-write";
import { useProtectedAsk } from "#/modules/config-store/use-protected-ask";
import { githubCommitsQueryOptions, githubFileSearchQueryOptions } from "#/modules/github/github.queries";
import { resolveGithubCommitServerFn } from "#/modules/github/github.functions";
import { Alert, AlertDescription } from "#/components/ui/alert";
import { Command, CommandDialog, CommandEmpty, CommandGroup, CommandItem, CommandList, CommandShortcut } from "#/components/ui/command";
import { InputGroupInput } from "#/components/ui/input-group";
import { Skeleton } from "#/components/ui/skeleton";
import { formatRelativeTime } from "#/utils/relative-time";
import { SourcePickerInput, SourcePickerLayout } from "#/routes/_protected/cloud/$organizationSlug/_project/-components/service-create/source-picker-layout";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { useCommitHold } from "#/components/store-write/use-commit-hold";
import { ServiceSettingInput } from "#/components/settings/ServiceSettingInput";

/**
 * A repository's GitHub ids, which branch and file pickers need: the Project's PR plans list every repository its
 * Services deploy from. Undefined until known.
 */
export function useRepositoryRef(organizationSlug: string, environment: EnvironmentRef, repository: string) {
  const plans = useCachedStoreView(organizationSlug, prPlansQuery(environment.project ?? ""));
  const plan = plans?.ok ? plans.value.plans.find((candidate) => candidate.repository === repository) : undefined;
  return plan ? { repositoryId: plan.repository_id, installationId: plan.installation_id } : undefined;
}

type GitRef = { repositoryId: number; installationId: number };

/**
 * Why you can't connect a repository or change a deploy branch in `environment`, or undefined when you can: in a
 * Protected Environment only those who may protect it do. Undefined until the listing and your role load; the Store refuses either way.
 */
export function useSourceLock(organizationSlug: string, environment: EnvironmentRef) {
  return useProtectedAsk(organizationSlug, environment) ? refusalFor("environments:protect", "change this") : undefined;
}

/** The branch a Git Service builds, picked from the repository's branches (typed when GitHub isn't known yet). */
export function StoreBranchField({ organizationSlug, repository, gitRef, value, change, locked, onSet }: {
  organizationSlug: string; repository: string; gitRef: GitRef | undefined; value: string; change: ServiceSettingChange | undefined;
  /** Why the branch can't change here, when it can't. */
  locked?: string;
  onSet: (branch: string) => Write;
}) {
  const setting = serviceSetting("branch");
  const [picking, setPicking] = useState(false);
  const [shown, hold] = useCommitHold(value);
  if (locked) {
    return (
      <SettingsRow label={setting.title} hint={locked} commit="none" control={
        <Button type="button" variant="outline" disabled data-changed={change ? true : undefined}>
          <GitBranchIcon data-icon="inline-start" />{shown || "Default branch"}<span className="sr-only">Change branch</span>
        </Button>
      } />
    );
  }
  if (!gitRef) {
    return (
      <SettingsRow label={setting.title} hint={setting.description} commit="confirm"
        control={<ServiceSettingInput ariaLabel={setting.title} placeholder="main" value={value} {...changedProps(change)} onCommit={(raw) => onSet(raw)} />} />
    );
  }
  return (
    <>
      <SettingsRow label={setting.title} hint={setting.description} commit="none" control={
        <Button type="button" variant="outline" data-changed={change ? true : undefined}
          title={change ? `Deployed: ${settingText(change.before)}` : undefined} onClick={() => setPicking(true)}>
          <GitBranchIcon data-icon="inline-start" />{shown || "Default branch"}<span className="sr-only">Change branch</span>
        </Button>
      } />
      <GitBranchSelectorDialog open={picking} onOpenChange={setPicking} organizationSlug={organizationSlug} repositoryFullName={repository}
        repositoryId={gitRef.repositoryId} installationId={gitRef.installationId}
        onSelectBranch={(branch) => { hold(branch, onSet(branch)); setPicking(false); }} />
    </>
  );
}

/** The Dockerfile a Git Service builds, suggesting the repository's Dockerfiles once the field is focused. */
export function StoreDockerfileField({ organizationSlug, gitRef, branch, value, change, onCommit }: {
  organizationSlug: string; gitRef: GitRef | undefined; branch: string; value: string; change: ServiceSettingChange | undefined;
  onCommit: (raw: string) => Write;
}) {
  const setting = serviceSetting("dockerfilePath");
  const [search, setSearch] = useState(false);
  const files = useQuery({
    ...githubFileSearchQueryOptions({ organizationSlug, repositoryId: gitRef?.repositoryId ?? 0, installationId: gitRef?.installationId ?? null,
      ref: branch, pattern: "**/*Dockerfile*" }),
    enabled: search && gitRef !== undefined && branch !== "",
    retry: false,
  });
  const suggestions = (files.data?.paths ?? []).filter((path) => !path.endsWith(".dockerignore"))
    .sort((left, right) => left.split("/").length - right.split("/").length || left.localeCompare(right));
  return (
    <SettingsRow label={setting.title} hint={setting.description} commit="confirm" control={
      <ServiceSettingInput ariaLabel={setting.title} placeholder="Dockerfile" value={value} {...changedProps(change)}
        suggestions={gitRef ? suggestions : undefined} suggestionsLoading={files.isFetching}
        suggestionsMessage={files.isError ? "Couldn’t load suggestions. Enter a path." : undefined}
        suggestionsNotice={files.data?.truncated ? "Some files are omitted. You can enter a path manually." : undefined}
        onFocus={() => setSearch(true)} onCommit={onCommit} />
    } />
  );
}

/** Who builds a Git Service first; part of its Deployment Policy, so it applies at once and Discard leaves it. */
export function StorePreferredBuilderField({ organizationSlug, value, onSet }: {
  organizationSlug: string; value: string | null;
  onSet: (builder: string | null) => Write;
}) {
  const setting = serviceSetting("preferredBuilder");
  const { machines, status } = useRuntimeLens(organizationSlug);
  const builders = [
    { id: "github", label: "GitHub Actions" },
    ...machines.filter((machine) => machine.acceptsBuilds).map((machine) => ({ id: machine.id, label: machine.name })),
  ];
  const [current, hold] = useCommitHold(value ?? "auto");
  const label = current === "auto" ? "Auto"
    : builders.find((builder) => builder.id === current)?.label
      // Only an observed machine list can say the server is gone.
      ?? (status === "observed" ? "A removed server" : "Unknown server");
  return (
    <SettingsRow label={setting.title} hint={setting.description} commit="change" control={
      <Select value={current} onValueChange={(next) => { if (next !== null && next !== current) hold(next, onSet(next === "auto" ? null : next)); }}>
        <SelectTrigger aria-label={setting.title}><SelectValue>{label}</SelectValue></SelectTrigger>
        <SelectContent>
          <SelectGroup><SelectItem value="auto" label="Auto">Auto</SelectItem></SelectGroup>
          <SelectSeparator />
          <SelectGroup>
            {builders.map((builder) => (
              <SelectItem key={builder.id} value={builder.id} label={builder.label}>{builder.label}</SelectItem>
            ))}
          </SelectGroup>
        </SelectContent>
      </Select>
    } />
  );
}

const SHA = /^[0-9a-f]{4,40}$/iu;

export function DeployVersionDialog({ open, onOpenChange, organizationSlug, repository, gitRef, branch, onPick }: {
  open: boolean; onOpenChange: (open: boolean) => void; organizationSlug: string; repository: string; gitRef: GitRef; branch: string;
  onPick: (commit: string) => void;
}) {
  const [query, setQuery] = useState("");
  const [problem, setProblem] = useState<string | null>(null);
  const [resolving, setResolving] = useState(false);
  const selector = { organizationSlug, repositoryId: gitRef.repositoryId, installationId: gitRef.installationId };
  const commits = useQuery({ ...githubCommitsQueryOptions({ ...selector, branch }), enabled: open, retry: false });
  const typed = useDeferredValue(query).trim().toLowerCase();
  const listed = (commits.data?.commits ?? []).filter((commit) =>
    typed === "" || commit.sha.startsWith(typed) || commit.message.toLowerCase().includes(typed));
  const pasted = SHA.test(typed) && !listed.some((commit) => commit.sha.startsWith(typed)) ? typed : null;
  const pick = (commit: string) => {
    setQuery("");
    onPick(commit);
  };
  const resolve = async (prefix: string) => {
    setProblem(null);
    setResolving(true);
    try {
      const found = await resolveGithubCommitServerFn({ data: { ...selector, ref: prefix } });
      if (found === null) return setProblem(`No commit ${prefix} in ${repository}.`);
      pick(found.sha);
    } catch {
      setProblem(`Couldn't read ${repository} on GitHub.`);
    } finally {
      setResolving(false);
    }
  };
  return (
    <CommandDialog open={open} onOpenChange={onOpenChange} title="Deploy a version" description={`Commits on ${branch}`}
      className="max-w-md" showCloseButton={false} surface="unstyled">
      <div className="flex w-full min-w-0 flex-col gap-2">
        {problem === null ? null : <Alert variant="destructive"><AlertDescription>{problem}</AlertDescription></Alert>}
        <SourcePickerLayout title={branch}>
          <Command shouldFilter={false} className="gap-3 p-0">
            <SourcePickerInput onBack={() => onOpenChange(false)} disabled={resolving}>
              <CommandPrimitive.Input asChild value={query} onValueChange={setQuery}>
                <InputGroupInput autoFocus aria-label="Search commits or paste a SHA" placeholder="Search or paste a SHA…" disabled={resolving} />
              </CommandPrimitive.Input>
            </SourcePickerInput>
            <CommandList>
              {commits.isPending ? (
                <div role="status" aria-label="Loading commits" className="flex flex-col gap-2 p-2">
                  {[0, 1, 2].map((row) => <Skeleton key={row} className="h-8 w-full" />)}
                </div>
              ) : null}
              {commits.isError ? <CommandEmpty>Couldn't load commits.</CommandEmpty> : null}
              {commits.isSuccess && listed.length === 0 && pasted === null ? <CommandEmpty>No commits match.</CommandEmpty> : null}
              {pasted === null ? null : (
                <CommandGroup>
                  <CommandItem value={`sha:${pasted}`} disabled={resolving} onSelect={() => void resolve(pasted)}>
                    <GitCommitHorizontalIcon />
                    <span>Deploy <span className="font-mono">{pasted.slice(0, 12)}</span></span>
                  </CommandItem>
                </CommandGroup>
              )}
              {listed.length === 0 ? null : (
                <CommandGroup>
                  {listed.map((commit) => (
                    <CommandItem key={commit.sha} value={commit.sha} disabled={resolving} onSelect={() => pick(commit.sha)}>
                      <span className="flex min-w-0 flex-1 flex-col">
                        <span className="truncate">{commit.message}</span>
                        <span className="truncate text-xs text-muted-foreground">
                          {[commit.author, commit.committed_at === null ? null : formatRelativeTime(new Date(commit.committed_at))].filter(Boolean).join(" · ")}
                        </span>
                      </span>
                      <CommandShortcut className="font-mono">{commit.sha.slice(0, 7)}</CommandShortcut>
                    </CommandItem>
                  ))}
                </CommandGroup>
              )}
            </CommandList>
          </Command>
        </SourcePickerLayout>
      </div>
    </CommandDialog>
  );
}
