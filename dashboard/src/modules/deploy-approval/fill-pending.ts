import type { Change } from "@ployz/sdk";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { envPath } from "#/modules/config-store/setting-paths";
import type { Sealer } from "#/modules/sealing/use-sealing";
import { besidePublic, madeSecret } from "#/modules/sealing/made-secret";
import { typedSecrets } from "#/modules/sealing/typed-secrets";
import { isPending, moved } from "./deploy-tap";
import type { DeployPlan } from "./deploy-tap.server";

export async function fillPending(
  command: AdmitDeploy,
  planned: DeployPlan,
  seal: () => Promise<Sealer>,
  edit: (changes: Change[]) => Promise<number | null>,
): Promise<AdmitDeploy | null> {
  if (planned.kind !== "refused" || !isPending(planned.details)) return null;
  const { environment, pending } = planned.details;
  const untyped = pending.flatMap((item) => "input" in item && typedSecrets.get(environment, item.service, item.key) === undefined ? [item] : []);
  if (untyped.length > 0 && !await typedSecrets.ask(environment, untyped)) return null;
  type Fill = { service: string; id: string; key: string } & ({ made: string; typed: null } | { made: null; typed: string });
  const fillable = pending.flatMap((item): Fill[] => {
    if ("generated" in item) return [{ ...item, made: item.generated, typed: null }];
    const typed = typedSecrets.get(environment, item.service, item.key);
    return typed === undefined ? [] : [{ ...item, made: null, typed }];
  });
  if (fillable.length === 0) return null;
  try {
    const sealer = await seal();
    const changes = await Promise.all(fillable.map(async ({ service, id, key, made, typed }): Promise<Change> => {
      const target = { environment, service: id };
      if (made === null) return { op: "set", path: envPath(service, key), value: { secret: await sealer({ key, value: typed, target }) } };
      const generated = await madeSecret(made);
      const value = await sealer({ key, value: generated.value, target });
      return { op: "set", path: envPath(service, key), value: { secret: besidePublic({ ...value, generated: made }, generated) } };
    }));
    const written = await edit(changes);
    return { ...command, version: moved(command.version, written) };
  } finally {
    for (const { service, key, typed } of fillable) if (typed !== null) typedSecrets.forget(environment, service, key);
  }
}
