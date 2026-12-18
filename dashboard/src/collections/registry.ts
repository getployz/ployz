import { canvasGroups, canvasPositions } from "#/modules/canvas/canvas.collection";
import { clusterDomain } from "#/modules/cluster-domain/cluster-domain.collection";
import { claimsLiveChange } from "#/modules/machines/add-server/passkey-join.queries";
import { organizationEnrollment } from "#/modules/machines/enrollment.collection";
import { membersChange } from "#/modules/organization/members.queries";
import { organizationChange } from "#/modules/organization/organization-state.queries";
import { organizationSetupCollection } from "#/modules/organization-setup/organization-setup.collection";
import { supportAccess } from "#/modules/support-access/support-access.collection";

/**
 * Every Org Store collection. Adding one is a declaration in its feature's `*.collection.ts`, a projection in its
 * `*.collection.server.ts` (listed in `registry.server.ts`), and a line here.
 */
export const orgCollections = [canvasPositions, canvasGroups, organizationEnrollment, clusterDomain, supportAccess, organizationSetupCollection] as const;

/** Every other change name a feature owns. */
export const orgChanges = [organizationChange, membersChange, claimsLiveChange] as const;

type NamesOf<T extends ReadonlyArray<{ readonly name: string }>> = { readonly [K in keyof T]: T[K]["name"] };

/** The names of `declarations`, keeping each literal. */
export const namesOf = <const T extends ReadonlyArray<{ readonly name: string }>>(declarations: T): NamesOf<T> => {
  const names = declarations.map((declaration) => declaration.name);
  // SAFETY: `NamesOf` maps each element to its own `name`, which is what `map` returns in the same order.
  return names as NamesOf<T>;
};
