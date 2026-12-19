import { useServerFn } from "@tanstack/react-start";
import { environmentId } from "@ployz/sdk/config";
import { DeleteOperationItemNotFoundError } from "@tanstack/query-db-collection";
import { Schema } from "effect";
import { toast } from "sonner";
import type { JsonValue } from "@ployz/sdk";
import { getCanvasGroupsCollection, getCanvasPositionsCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { toErrorMessage } from "#/lib/error-message";
import { inputRules } from "#/lib/input-rules";
import {
  createCanvasGroupServerFn,
  removeCanvasGroupServerFn,
} from "#/modules/canvas/canvas-groups.functions";
import type { CanvasGroupMemberInput } from "#/modules/canvas/canvas-groups";
import { canvasPositionKey } from "#/modules/canvas/canvas-positions";
import { fetchStoreView, templatePlanQuery } from "#/modules/config-store/store-view.queries";
import { showRefusalInline, useStoreWriter } from "#/modules/config-store/store-write";
import { besidePublic, madeSecret } from "#/modules/sealing/made-secret";
import { useSealing } from "#/modules/sealing/use-sealing";
import { typedSecrets } from "#/modules/sealing/typed-secrets";
import {
  GROUP_PAD_TOP,
  GROUP_PAD_X,
  SERVICE_NODE_HEIGHT,
  SERVICE_NODE_WIDTH,
  SNAP_GRID,
} from "../../$projectSlug/$environmentSlug/-components/canvas/constants";
import type { FlowPosition } from "../../$projectSlug/$environmentSlug/-components/canvas/types";
import {
  usePlaceNewNode,
  writeLatestCanvasPositions,
} from "../../$projectSlug/$environmentSlug/-components/canvas/useCanvasPositionMutation";
import type { CreatedService, NewServicePlacement } from "./useServiceCreator";
import { type Batch, type ConfigCommand, type PlannedTemplateGroup, type TemplateDomainChoice, type TemplateSecretSlot, type TemplateSpec } from "#/modules/config-store/store-view-types";

export type InstallTemplateOptions = {
  template: TemplateSpec;
  target: NewServicePlacement;
  name?: string;
  inputs?: Record<string, JsonValue>;
  secretInputs?: Record<string, string>;
  domains?: Record<string, TemplateDomainChoice>;
  /** Suppresses `store-write.ts`'s default error toast on Batch refusal when the caller shows it inline. */
  showRefusalInline?: boolean;
};

export type InstallTemplateTiming = {
  planMs: number;
  sealMs?: number;
};

export type CreatedTemplate = CreatedService & {
  /** Whether the template staged multiple services inside a group (so the canvas stays open to show the stack). */
  grouped: boolean;
  /** Measured client-side planning + sealing time in milliseconds once sealing finishes. */
  timing?: InstallTemplateTiming;
};

const isJsonObject = Schema.is(Schema.Record(Schema.String, Schema.Unknown));

function ensureJsonObject(value: JsonValue | undefined): Record<string, JsonValue> {
  if (!isJsonObject(value)) return {};
  // SAFETY: `value` is typed as `JsonValue` and `isJsonObject` confirmed it is a non-array record.
  return value as Record<string, JsonValue>;
}

/** Whether a template needs the Configure form before staging: any required input lacking a default. */
export function requiresConfigureForm(template: TemplateSpec): boolean {
  return (template.inputs ?? []).some((input) => input.required && input.default == null);
}

/** Stable key identifying a secret slot inside a planned template Batch. */
export function secretSlotKey(slot: Pick<TemplateSecretSlot, "serviceId" | "envKey">): string {
  return `${slot.serviceId}:${slot.envKey}`;
}

/**
 * Replaces every secret slot in `batch` with the corresponding sealed payload (or `{ sealing: true }`
 * for optimistic display), leaving non-secret commands and env vars intact.
 */
export function applyTemplateSecrets(
  batch: Batch,
  slots: readonly TemplateSecretSlot[],
  sealedValues: ReadonlyMap<string, JsonValue>,
): ConfigCommand {
  const commands = structuredClone(batch.commands);
  if (slots.length === 0) {
    return { command: "batch", ...batch, commands };
  }

  let edit = commands.find((cmd): cmd is Extract<typeof cmd, { command: "edit" }> => cmd.command === "edit");
  if (!edit) {
    edit = { command: "edit", environment: batch.environment, expect: null, changes: [] };
    commands.push(edit);
  }

  for (const slot of slots) {
    const sealed = sealedValues.get(secretSlotKey(slot));
    if (sealed === undefined) {
      throw new Error(`Missing sealed value for ${slot.serviceName}.${slot.envKey}`);
    }
    let patch = edit.changes.find(
      (change): change is Extract<typeof change, { op: "patch" }> =>
        change.op === "patch" && change.path === slot.serviceName,
    );
    if (!patch) {
      patch = { op: "patch", path: slot.serviceName, value: {} };
      edit.changes.push(patch);
    }
    const patchValue = ensureJsonObject(patch.value);
    patch.value = patchValue;
    const env = ensureJsonObject(patchValue["env"]);
    patchValue["env"] = env;
    env[slot.envKey] = slot.exported
      ? { value: { secret: sealed }, exported: true }
      : { secret: sealed };
  }

  return { command: "batch", ...batch, commands };
}

type NodePositions = {
  services: Map<string, FlowPosition>;
  volumes: Map<string, FlowPosition>;
  configs: Map<string, FlowPosition>;
};

/** Computes neat grid coordinates for Services, Volumes, and Configs created by a template Batch. */
export function layoutTemplateNodes(batch: Batch, origin: FlowPosition): NodePositions {
  const services = new Map<string, FlowPosition>();
  const volumes = new Map<string, FlowPosition>();
  const configs = new Map<string, FlowPosition>();

  const serviceCommands = batch.commands.filter(
    (cmd): cmd is Extract<typeof cmd, { command: "create_service" }> => cmd.command === "create_service",
  );
  const volumeCommands = batch.commands.filter(
    (cmd): cmd is Extract<typeof cmd, { command: "create_volume" }> => cmd.command === "create_volume",
  );
  const configCommands = batch.commands.filter(
    (cmd): cmd is Extract<typeof cmd, { command: "create_config" }> => cmd.command === "create_config",
  );

  const colStep = SERVICE_NODE_WIDTH + SNAP_GRID[0] * 2;
  const rowStep = SERVICE_NODE_HEIGHT + SNAP_GRID[1] * 4;
  const cols = Math.max(1, Math.min(serviceCommands.length, 3));
  const servicePosByName = new Map<string, FlowPosition>();

  serviceCommands.forEach((cmd, index) => {
    const col = index % cols;
    const row = Math.floor(index / cols);
    const pos = { x: origin.x + col * colStep, y: origin.y + row * rowStep };
    services.set(cmd.id, pos);
    servicePosByName.set(cmd.name, pos);
  });

  const mountsPerService = new Map<string, number>();
  let unmountedVolIndex = 0;
  const baseBelowServicesY = origin.y + Math.ceil(Math.max(1, serviceCommands.length) / cols) * rowStep;

  for (const cmd of volumeCommands) {
    const firstMount = cmd.mounts[0];
    const hostPos = firstMount ? servicePosByName.get(firstMount.service) : undefined;
    if (hostPos && firstMount) {
      const count = mountsPerService.get(firstMount.service) ?? 0;
      mountsPerService.set(firstMount.service, count + 1);
      volumes.set(cmd.id, {
        x: hostPos.x,
        y: hostPos.y + SERVICE_NODE_HEIGHT + SNAP_GRID[1] * 2 + count * (SERVICE_NODE_HEIGHT + SNAP_GRID[1]),
      });
    } else {
      volumes.set(cmd.id, {
        x: origin.x + unmountedVolIndex * colStep,
        y: baseBelowServicesY,
      });
      unmountedVolIndex += 1;
    }
  }

  configCommands.forEach((cmd, index) => {
    configs.set(cmd.id, {
      x: origin.x + index * colStep,
      y: baseBelowServicesY + (unmountedVolIndex > 0 ? rowStep : 0),
    });
  });

  return { services, volumes, configs };
}

function membersOfGroup(group: PlannedTemplateGroup, positions: NodePositions): CanvasGroupMemberInput[] {
  const members: CanvasGroupMemberInput[] = [];
  for (const id of group.serviceIds) {
    const pos = positions.services.get(id);
    members.push({ resourceType: "service", resourceId: id, ...(pos && { x: pos.x, y: pos.y }) });
  }
  for (const id of group.volumeIds) {
    const pos = positions.volumes.get(id);
    members.push({ resourceType: "volume", resourceId: id, ...(pos && { x: pos.x, y: pos.y }) });
  }
  for (const id of group.configIds) {
    const pos = positions.configs.get(id);
    members.push({ resourceType: "config", resourceId: id, ...(pos && { x: pos.x, y: pos.y }) });
  }
  return members;
}

/**
 * Plans a template via `TemplatePlanQuery`, places its nodes (inside plain `CanvasGroupNode`s when
 * the template declares groups), seals all generated and user-supplied secret slots client-side in
 * one `sealer()` round trip, commits the atomic `Batch`, rolls back created canvas groups on any
 * seal or Batch failure, and runs any post-batch custom `AddDomain` commands once the Batch lands.
 */
async function deleteIfSynced<TKey extends string>(
  collection: { utils: { writeDelete: (key: TKey) => Promise<void> } },
  key: TKey,
) {
  try {
    await collection.utils.writeDelete(key);
  } catch (error) {
    if (error instanceof DeleteOperationItemNotFoundError) return;
    throw error;
  }
}

export function useInstallTemplate(organizationSlug: string) {
  const scope = useCollectionScope();
  const writer = useStoreWriter(organizationSlug);
  const place = usePlaceNewNode(organizationSlug);
  const sealing = useSealing(organizationSlug);
  const groupsCollection = getCanvasGroupsCollection(organizationSlug, scope);
  const positionsCollection = getCanvasPositionsCollection(organizationSlug, scope);
  const createCanvasGroupFn = useServerFn(createCanvasGroupServerFn);
  const removeCanvasGroupFn = useServerFn(removeCanvasGroupServerFn);

  return async (options: InstallTemplateOptions): Promise<CreatedTemplate> => {
    const { template, target, name, inputs = {}, secretInputs = {}, domains = {} } = options;
    const secretInputsProvided = Object.entries(secretInputs)
      .filter(([, value]) => value.length > 0)
      .map(([key]) => key);

    const planStart = performance.now();
    const plan = await fetchStoreView(
      organizationSlug,
      scope,
      templatePlanQuery({
        environment: target.store,
        spec: template,
        name: name?.trim() || undefined,
        inputs,
        secretInputsProvided,
        domains,
      }),
    );
    const planMs = Math.round((performance.now() - planStart) * 10) / 10;

    const firstService = plan.batch.commands.find(
      (cmd): cmd is Extract<typeof cmd, { command: "create_service" }> => cmd.command === "create_service",
    );
    if (!firstService) {
      throw new Error("The template plan created no services.");
    }

    const grouped = plan.groups.length > 0;
    const nodeOrigin = grouped
      ? { x: target.position.x + GROUP_PAD_X, y: target.position.y + GROUP_PAD_TOP }
      : target.position;
    const positions = layoutTemplateNodes(plan.batch, nodeOrigin);

    const createdGroupIds: string[] = [];
    const rollbackGroups = async () => {
      for (const groupId of [...createdGroupIds].reverse()) {
        const removed = await removeCanvasGroupFn({
          data: { organizationSlug, namespace: target.namespace, groupId },
        }).catch(() => null);
        if (removed) {
          const { childGroups, positions: released } = removed.data;
          if (childGroups.length > 0) await groupsCollection.utils.writeUpsert(childGroups).catch(() => {});
          if (released.length > 0) await writeLatestCanvasPositions(positionsCollection, released).catch(() => {});
        }
        await deleteIfSynced(positionsCollection, canvasPositionKey({ resourceType: "group", resourceId: groupId })).catch(() => {});
        await deleteIfSynced(groupsCollection, groupId).catch(() => {});
      }
    };

    try {
      if (grouped) {
        const createGroupTree = async (group: PlannedTemplateGroup, parentGroupId: string | null) => {
          const id = crypto.randomUUID();
          const created = await createCanvasGroupFn({
            data: {
              organizationSlug,
              namespace: target.namespace,
              id,
              name: group.name,
              parentGroupId,
              position: parentGroupId === (target.groupId ?? null) ? target.position : undefined,
              members: membersOfGroup(group, positions),
            },
          });
          createdGroupIds.push(id);
          const { group: groupRow, position, members, childGroups } = created.data;
          await groupsCollection.utils.writeUpsert([groupRow, ...childGroups]);
          const positionRows = [...(position ? [position] : []), ...members];
          if (positionRows.length > 0) await writeLatestCanvasPositions(positionsCollection, positionRows);
          for (const child of group.children ?? []) {
            await createGroupTree(child, id);
          }
        };
        for (const group of plan.groups) {
          await createGroupTree(group, target.groupId ?? null);
        }
      } else {
        const groupId = target.groupId ?? null;
        for (const [id, pos] of positions.services) {
          place({ namespace: target.namespace, resourceType: "service", resourceId: id, x: pos.x, y: pos.y, groupId });
        }
        for (const [id, pos] of positions.volumes) {
          place({ namespace: target.namespace, resourceType: "volume", resourceId: id, x: pos.x, y: pos.y, groupId });
        }
        for (const [id, pos] of positions.configs) {
          place({ namespace: target.namespace, resourceType: "config", resourceId: id, x: pos.x, y: pos.y, groupId });
        }
      }
    } catch (error) {
      await rollbackGroups();
      throw error;
    }

    const optimisticMap = new Map<string, JsonValue>(
      plan.secretSlots.map((slot) => [secretSlotKey(slot), { sealing: true }]),
    );
    const shown = applyTemplateSecrets(plan.batch, plan.secretSlots, optimisticMap);

    const timing: InstallTemplateTiming = { planMs };
    let sealed: Promise<ConfigCommand> | undefined;
    const seal = async (): Promise<ConfigCommand> => {
      if (plan.secretSlots.length === 0) {
        timing.sealMs = 0;
        return { command: "batch", ...plan.batch };
      }
      const sealStart = performance.now();
      const sealer = await sealing.sealerOnceServer();
      if (sealer === null) {
        timing.sealMs = 0;
        const install = crypto.randomUUID();
        const typed = plan.secretSlots.flatMap((slot) => slot.kind.kind === "generated" ? [] : [{ slot, input: slot.kind.inputKey }]);
        return applyTemplateSecrets(plan.batch, typed.map(({ slot }) => slot), new Map(typed.map(({ slot, input }): [string, JsonValue] => {
          const plaintext = secretInputs[input];
          if (plaintext !== undefined) typedSecrets.keep(environmentId(target.namespace), slot.serviceName, slot.envKey, plaintext);
          const rules = inputRules(template.inputs?.find((candidate) => candidate.key === input) ?? {});
          const awaitInput = `${install}:${input}`;
          return [secretSlotKey(slot), rules === undefined ? { awaitInput } : { awaitInput, rules }];
        })));
      }
      const entries = await Promise.all(plan.secretSlots.map(async (slot): Promise<[string, JsonValue]> => {
        if (slot.kind.kind === "generated") {
          const made = await madeSecret(slot.kind.generator);
          const encrypted = await sealer({
            key: slot.envKey,
            value: made.value,
            target: { environment: environmentId(target.namespace), service: slot.serviceId },
          });
          const generated = { ...encrypted, generated: slot.kind.generator, replace: true };
          return [secretSlotKey(slot), besidePublic(generated, made)];
        }
        const plaintext = secretInputs[slot.kind.inputKey];
        if (plaintext === undefined) {
          throw new Error(`Missing secret value for ${slot.kind.inputKey}.`);
        }
        const encrypted = await sealer({
          key: slot.envKey,
          value: plaintext,
          target: { environment: environmentId(target.namespace), service: slot.serviceId },
        });
        return [secretSlotKey(slot), { ...encrypted }];
      }));
      timing.sealMs = Math.round((performance.now() - sealStart) * 10) / 10;
      return applyTemplateSecrets(plan.batch, plan.secretSlots, new Map(entries));
    };

    const batchWrite = writer.commit(shown, [], () =>
      (sealed ??= seal().catch((error) => {
        sealed = undefined;
        throw error;
      })),
    );
    if (options.showRefusalInline) showRefusalInline(batchWrite);
    const persisted = batchWrite.then(
      async (written) => {
        for (const domain of plan.postBatchDomains) {
          const domainWrite = writer.commit({ command: "add_domain", ...domain });
          showRefusalInline(domainWrite);
          try {
            await domainWrite;
          } catch (error) {
            const label = domain.hostname ?? domain.service;
            toast.error(`Template staged, but ${label} couldn’t be attached.`, {
              description: toErrorMessage(error, "Attach a domain from the service’s Networking tab."),
            });
          }
        }
        return written;
      },
      async (error) => {
        await rollbackGroups();
        throw error;
      },
    );
    // Keep fire-and-forget callers free of unhandled rejections while still propagating to awaiting callers.
    persisted.catch(() => {});

    return {
      service: { id: firstService.id },
      grouped,
      persisted,
      timing,
    };
  };
}
