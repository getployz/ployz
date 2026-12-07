import type { DatabasePreset } from "@ployz/sdk";
import { DATABASE_PASSWORD, DATABASE_PRESETS } from "@ployz/sdk/database-presets";

export { DATABASE_PASSWORD, DATABASE_PRESETS, type DatabasePreset };

/** Whether `template` is one of Ployz's database presets (standalone or composed inside an app template). */
export const isDatabaseTemplate = (template: { id: string } | null | undefined): boolean =>
  template != null && DATABASE_PRESETS.some((preset) => preset.id === template.id);

/** A Service Template as people read it: its catalog name or preset label, else its id. */
export const templateLabel = (
  { id }: { id: string },
  catalog?: readonly { id?: string | null; name: string }[],
) => catalog?.find((entry) => entry.id === id)?.name
  ?? DATABASE_PRESETS.find((preset) => preset.id === id)?.label
  ?? id;
