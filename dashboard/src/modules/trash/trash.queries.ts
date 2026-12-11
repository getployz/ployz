/** @data-source remote: Server Trash and Organization Trash, read from Servers on demand when their pages open */
import { useRef } from "react";
import { queryOptions, skipToken, useQuery, useQueryClient } from "@tanstack/react-query";
import type { ConfigCommand, EnvironmentRef, MachineId, RestoreListing, RestoreStaged } from "@ployz/sdk";
import { Option, Schema } from "effect";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { rustMachineIdSchema } from "#/lib/schema";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { volumeNodePath } from "#/modules/config-store/setting-paths";
import { fetchStoreView, invalidateViews, volumesQuery } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { serverDistrust } from "#/modules/passkeys/kept-answer";
import { approvedTrashInto } from "./trash-approval";
import { listOrganizationTrashServerFn, listServerTrashServerFn, restoreTrashIntoServerFn } from "./trash.functions";

export const serverTrashKey = (organizationSlug: string, machineId: string) => ["server-trash", organizationSlug, machineId] as const;

export const serverTrash = (organizationSlug: string, machineId: string) => queryOptions({
  queryKey: serverTrashKey(organizationSlug, machineId),
  queryFn: () => listServerTrashServerFn({ data: { organizationSlug, machineId } }),
  staleTime: 60_000,
});

export const organizationTrashKey = (organizationSlug: string) => ["organization-trash", organizationSlug] as const;

export const organizationTrash = (organizationSlug: string) => queryOptions({
  queryKey: organizationTrashKey(organizationSlug),
  queryFn: () => listOrganizationTrashServerFn({ data: { organizationSlug } }),
  staleTime: 60_000,
});

export function useEnvironmentTakenVolumes(organizationSlug: string, environment: EnvironmentRef | null) {
  const scope = useCollectionScope();
  return useQuery({
    queryKey: [...organizationTrashKey(organizationSlug), "taken-volumes", environment] as const,
    queryFn: environment === null ? skipToken : async () => {
      const view = await fetchStoreView(organizationSlug, scope, volumesQuery(environment));
      return new Set(view.volumes.map((volume) => volume.name));
    },
    staleTime: Infinity,
    gcTime: 0,
  });
}

export type RestoreTrashIntoInput = {
  readonly environment: EnvironmentRef;
  readonly name: string;
  readonly trashId: string;
  readonly machine: MachineId;
  readonly sourceName: string;
  readonly bound: number;
  /** Unix seconds when the entry went to Trash. */
  readonly trashedAtSeconds: number;
};

function randomBirthNonce(): string {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

export function useTrashRestoreInto(organizationSlug: string) {
  const queryClient = useQueryClient();
  const writer = useStoreWriter(organizationSlug);
  const stagedCache = useRef<{ readonly key: string; readonly staged: RestoreStaged } | null>(null);
  return async (input: RestoreTrashIntoInput) => {
    const key = JSON.stringify([input.environment, input.name, input.trashId, input.machine, input.bound]);
    let staged: RestoreStaged;
    if (stagedCache.current?.key === key) {
      staged = stagedCache.current.staged;
    } else {
      const command: ConfigCommand = {
        command: "restore_trash",
        id: crypto.randomUUID(),
        environment: input.environment,
        name: input.name,
        trash_id: input.trashId,
        machine: input.machine,
        source_name: input.sourceName,
        bound: input.bound,
        at: input.trashedAtSeconds * 1000,
        made_at: Date.now(),
        nonce: randomBirthNonce(),
      };
      const written = await writer.commit(command);
      if (written.written !== "restored") throw new Error("The restore wasn't staged. Try again.");
      staged = written;
      stagedCache.current = { key, staged };
    }

    let approval;
    try {
      approval = await approvedTrashInto(queryClient, organizationSlug, {
        machine: input.machine,
        id: input.trashId,
        namespace: staged.namespace,
        into: staged.into,
        birth: staged.birth,
      });
    } catch (error) {
      stagedCache.current = null;
      await writer.commit({ command: "discard", environment: input.environment, path: volumeNodePath(staged.volume.name), version: null }).catch(() => undefined);
      throw error;
    }

    await approval
      .send((signed) =>
        restoreTrashIntoServerFn({
          data: {
            organizationSlug,
            environment: input.environment,
            machine: input.machine,
            bound: input.bound,
            approval: signed,
          },
        }),
      )
      .catch((error) => {
        throw serverDistrust(error);
      });

    stagedCache.current = null;
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: organizationTrashKey(organizationSlug) }),
      queryClient.invalidateQueries({ queryKey: serverTrashKey(organizationSlug, input.machine) }),
      invalidateViews(queryClient, organizationSlug, new Set([environmentKey(input.environment)])),
    ]);
    return staged.volume;
  };
}

export function useTrashRestoreRetry(organizationSlug: string, environment: EnvironmentRef) {
  const queryClient = useQueryClient();
  return (restore: RestoreListing, namespace: string | null, bound: number) => {
    const { trash, into, birth } = restore;
    if (trash === undefined || into === undefined || birth === undefined || namespace === null) return null;
    const decoded = Schema.decodeUnknownOption(rustMachineIdSchema)(trash.machine);
    if (Option.isNone(decoded)) return null;
    const machine = decoded.value;
    return async () => {
      const approval = await approvedTrashInto(queryClient, organizationSlug, {
        machine,
        id: trash.id,
        namespace,
        into,
        birth,
      });
      await approval
        .send((signed) =>
          restoreTrashIntoServerFn({
            data: {
              organizationSlug,
              environment,
              machine,
              bound,
              approval: signed,
            },
          }),
        )
        .catch((error) => {
          throw serverDistrust(error);
        });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: organizationTrashKey(organizationSlug) }),
        queryClient.invalidateQueries({ queryKey: serverTrashKey(organizationSlug, machine) }),
        invalidateViews(queryClient, organizationSlug, new Set([environmentKey(environment)])),
      ]);
    };
  };
}
