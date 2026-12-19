import type { SupportAccessRow } from "./support-access";
import { defineOrgCollection } from "#/collections/change-log/declare";

/** Whether the Organization lets Ployz support open it: no row reads as off. */
export const supportAccess = defineOrgCollection({
  name: "organization_support_access",
  sources: ["organization_support_access"],
  key: (row: SupportAccessRow) => row.id,
});
