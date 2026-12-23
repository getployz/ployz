import { useLiveQuery } from "@tanstack/react-db";
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { GitHubMarkIcon } from "#/components/icons/github-mark";
import { Button } from "#/components/ui/button";
import { Combobox, ComboboxContent, ComboboxEmpty, ComboboxInput, ComboboxItem, ComboboxList } from "#/components/ui/combobox";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "#/components/ui/empty";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Skeleton } from "#/components/ui/skeleton";
import { toErrorMessage } from "#/lib/error-message";
import { rootDirOf } from "#/modules/drafts/staged-source";
import { getGithubReposCollection, type GithubRepositoryView } from "#/modules/github/github.collection";
import { githubBranchesQueryOptions, githubFoldersQueryOptions, githubRepoAccessQueryOptions } from "#/modules/github/github.queries";
import { organizationStateQueryOptions } from "#/modules/organization/organization-state.queries";
import { useLiveCluster, useStaging } from "../live-cluster-provider";
import { NAME, NAME_RULE } from "./add-service";

type Props = { namespace: string; taken: ReadonlySet<string> };

/** A new Service built from a GitHub branch, staged until a Deploy signs it. Hidden where Cloud can't sign one yet. */
export function AddFromGithub({ namespace, taken }: Props) {
  const { organizationSlug } = useLiveCluster();
  const offered = useQuery(organizationStateQueryOptions(organizationSlug)).data?.addFromGithub === true;
  const [open, setOpen] = useState(false);
  if (!offered) return null;
  return (
    <>
      <Button variant="outline" size="sm" onClick={() => setOpen(true)}>Add from GitHub</Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Add from GitHub</DialogTitle>
          </DialogHeader>
          <Repositories namespace={namespace} taken={taken} onClose={() => setOpen(false)} />
        </DialogContent>
      </Dialog>
    </>
  );
}

function Repositories(props: Props & { onClose: () => void }) {
  const { organizationSlug } = useLiveCluster();
  const access = useQuery(githubRepoAccessQueryOptions(organizationSlug));
  const { data: repositories, isReady, isLoadingError } = useLiveQuery(getGithubReposCollection({ ...useCollectionScope(), organizationSlug }));
  if (access.isError || isLoadingError) return <p role="alert" className="text-sm text-destructive">Your repositories couldn't be read. Close this and try again.</p>;
  if (access.data === undefined || !isReady) return <Skeleton className="h-64 w-full" />;
  if (!access.data.hasInstallations) {
    return (
      <Empty>
        <EmptyHeader>
          <EmptyMedia variant="icon"><GitHubMarkIcon /></EmptyMedia>
          <EmptyTitle>No GitHub account connected</EmptyTitle>
          <EmptyDescription>An owner or admin can connect one.</EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          {/* A new tab, so this visit stays connected to the Servers. Coming back here reads the accounts again. */}
          <Button nativeButton={false} render={<a href={`/cloud/${organizationSlug}/~/settings?section=github`} target="_blank" rel="noopener" />}>Open GitHub settings</Button>
        </EmptyContent>
      </Empty>
    );
  }
  return <PickForm {...props} repositories={repositories} />;
}

/** A Service name from a folder's or repository's, such as `my-site` from `My_Site`. */
const nameFrom = (text: string) =>
  text.toLowerCase().replace(/[^a-z0-9]+/gu, "-").replace(/^[^a-z]+|-+$/gu, "").slice(0, 63);

function PickForm({ namespace, taken, onClose, repositories }: Props & { onClose: () => void; repositories: ReadonlyArray<GithubRepositoryView> }) {
  const { organizationSlug } = useLiveCluster();
  const { stageFromGithub } = useStaging(namespace);
  const [repository, setRepository] = useState<GithubRepositoryView | null>(null);
  const [branch, setBranch] = useState<string | null>(null);
  const [folder, setFolder] = useState("/");
  const [typedName, setTypedName] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const picked = { organizationSlug, repositoryId: repository?.id ?? 0, installationId: repository?.installation_id ?? 0 };
  const branches = useQuery({ ...githubBranchesQueryOptions(picked), enabled: repository !== null });
  const folders = useQuery({ ...githubFoldersQueryOptions({ ...picked, branch: branch ?? "" }), enabled: repository !== null && branch !== null });
  const rootDir = rootDirOf(folder);
  const listed = folders.data?.folders.find(({ path }) => path === rootDir);
  const name = typedName ?? nameFrom(rootDir === "/" ? repository?.name ?? "" : rootDir.split("/").at(-1) ?? "");

  const pickRepository = (next: GithubRepositoryView | null) => {
    setRepository(next);
    setBranch(next?.default_branch ?? null);
    setFolder("/");
    stageFromGithub.reset();
  };
  const submit = () => {
    if (repository === null || branch === null) return;
    if (!NAME.test(name)) return setProblem(NAME_RULE);
    if (taken.has(name)) return setProblem(`${name} is already a service here.`);
    stageFromGithub.mutate(
      { name, repositoryId: repository.id, installationId: repository.installation_id, branch, folder: rootDir },
      { onSuccess: onClose },
    );
  };

  return (
    <>
      <form id="add-from-github" className="flex flex-col gap-4" onSubmit={(event) => { event.preventDefault(); submit(); }}>
        <Field>
          <FieldLabel htmlFor="github-repository">Repository</FieldLabel>
          <Combobox items={repositories} value={repository} onValueChange={pickRepository} limit={100}
            itemToStringLabel={(row) => row.full_name} isItemEqualToValue={(row, value) => row.id === value.id && row.installation_id === value.installation_id}>
            <ComboboxInput id="github-repository" placeholder="Search repositories" />
            <ComboboxContent>
              <ComboboxEmpty>No repositories match.</ComboboxEmpty>
              <ComboboxList>
                {(row: GithubRepositoryView) => <ComboboxItem key={`${row.installation_id}:${row.id}`} value={row}>{row.full_name}</ComboboxItem>}
              </ComboboxList>
            </ComboboxContent>
          </Combobox>
        </Field>
        <Field data-disabled={repository === null || undefined}>
          <FieldLabel htmlFor="github-branch">Branch</FieldLabel>
          <Combobox items={branches.data?.branches.map((row) => row.name) ?? []} value={branch} onValueChange={setBranch} limit={100} disabled={repository === null}>
            <ComboboxInput id="github-branch" disabled={repository === null} />
            <ComboboxContent>
              <ComboboxEmpty>{branches.isPending ? "Reading branches…" : "No branches match."}</ComboboxEmpty>
              <ComboboxList>
                {(row: string) => <ComboboxItem key={row} value={row}>{row}</ComboboxItem>}
              </ComboboxList>
            </ComboboxContent>
          </Combobox>
          {branches.isError ? <FieldError>{toErrorMessage(branches.error, "Its branches couldn't be read.")}</FieldError> : null}
        </Field>
        <Field data-disabled={branch === null || undefined}>
          <FieldLabel htmlFor="github-folder">Folder</FieldLabel>
          <Combobox items={folders.data?.folders.map(({ path }) => path) ?? []} value={folder} inputValue={folder}
            onInputValueChange={setFolder} onValueChange={(next) => { if (next !== null) setFolder(next); }} limit={100} disabled={branch === null}>
            <ComboboxInput id="github-folder" className="font-mono" disabled={branch === null} />
            <ComboboxContent>
              <ComboboxEmpty>{folders.isPending ? "Reading folders…" : "No folders match."}</ComboboxEmpty>
              <ComboboxList>
                {(row: string) => <ComboboxItem key={row} value={row} className="font-mono">{row}</ComboboxItem>}
              </ComboboxList>
            </ComboboxContent>
          </Combobox>
          {folders.isError ? <FieldError>{toErrorMessage(folders.error, "Its folders couldn't be read.")}</FieldError>
            : listed === undefined ? null
              : <FieldDescription>{listed.dockerfile ? "Builds with its Dockerfile." : "No Dockerfile here, so Ployz detects how to build it."}</FieldDescription>}
        </Field>
        <Field data-invalid={problem !== null || undefined}>
          <FieldLabel htmlFor="github-name">Name</FieldLabel>
          <Input id="github-name" className="font-mono" value={name} placeholder="web" onChange={(event) => { setTypedName(event.target.value); setProblem(null); }} />
          {problem !== null ? <FieldError>{problem}</FieldError> : null}
        </Field>
        {stageFromGithub.isError ? <FieldError>{toErrorMessage(stageFromGithub.error, "It wasn't staged.")}</FieldError> : null}
      </form>
      <DialogFooter>
        <Button variant="outline" onClick={onClose}>Cancel</Button>
        <Button type="submit" form="add-from-github" disabled={repository === null || branch === null || stageFromGithub.isPending}>Stage service</Button>
      </DialogFooter>
    </>
  );
}
