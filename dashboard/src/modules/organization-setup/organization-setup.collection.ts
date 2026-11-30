import type { OrganizationSetupRow } from "./organization-setup";
import { defineOrgCollection } from "#/collections/change-log/declare";

/** The Organization's Setup: its traffic plan and whether it finished. No row reads as not started. */
export const organizationSetupCollection = defineOrgCollection({
  name: "organization_setup",
  sources: ["organization_setup"],
  key: (row: OrganizationSetupRow) => row.id,
});
