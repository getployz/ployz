/**
 * A sealed value can arrive without its value: Pending. A copy this browser made, such as a Database Preset's password,
 * is made again here; a secret a person typed before their first Server joined comes from this tab's memory. The Store
 * refuses a Deploy that needs one and lists each. Before the Deploy is planned again, this browser seals each value it
 * has and writes them in one edit, so Cloud never sees one. A typed secret this tab doesn't hold is asked for first; if
 * the person closes the ask, it stays Pending and the plan's refusal says so.
 */
import type { Change } from "@ployz/sdk";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { envPath } from "#/modules/config-store/setting-paths";
import type { Sealer } from "#/modules/sealing/use-sealing";
import { besidePublic, madeSecret } from "#/modules/sealing/made-secret";
import { typedSecrets } from "#/modules/sealing/typed-secrets";
import { isPending, moved } from "./deploy-tap";
import type { DeployPlan } from "./deploy-tap.server";

/**
 * `command` once each Pending value `planned` names that this browser can make or holds is sealed and written by `edit`,
 * which answers the revision it wrote. Its version moves past that one write, so the review it names still holds. Null
 * when there is nothing to fill.
 */
export async function fillPending(
  command: AdmitDeploy,
  planned: DeployPlan,
  seal: () => Promise<Sealer>,
  edit: (changes: Change[]) => Promise<number | null>,
): Promise<AdmitDeploy | null> {
  if (planned.kind !== "refused" || !isPending(planned.details)) return null;
  const { environment, pending } = planned.details;
  const untyped = pending.filter((item) => !("generated" in item) && typedSecrets.get(environment, item.service, item.key) === undefined);
  if (untyped.length > 0 && !await typedSecrets.ask(environment, untyped.map(({ service, key }) => ({ service, key })))) return null;
  const fillable = pending.filter((item) => "generated" in item || typedSecrets.get(environment, item.service, item.key) !== undefined);
  if (fillable.length === 0) return null;
  const sealer = await seal();
  const changes = await Promise.all(fillable.map(async (item): Promise<Change> => {
    const target = { environment, service: item.id };
    if ("generated" in item) {
      const made = await madeSecret(item.generated);
      const value = await sealer({ key: item.key, value: made.value, target });
      return { op: "set", path: envPath(item.service, item.key), value: { secret: besidePublic({ ...value, generated: item.generated }, made) } };
    }
    const value = await sealer({ key: item.key, value: typedSecrets.get(environment, item.service, item.key) ?? "", target });
    return { op: "set", path: envPath(item.service, item.key), value: { secret: value } };
  }));
  const written = await edit(changes);
  for (const item of fillable) if (!("generated" in item)) typedSecrets.forget(environment, item.service, item.key);
  return { ...command, version: moved(command.version, written) };
}
