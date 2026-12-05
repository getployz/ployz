import { Schema } from "effect";
import { tabSearchSchema } from "#/lib/tab-search";

export const VOLUME_PAGES = [
  { id: "mirrors", label: "Mirrors" },
  { id: "snapshots", label: "Snapshots" },
  { id: "settings", label: "Settings" },
] as const;

export const volumePageSchema = Schema.Literals(VOLUME_PAGES.map((page) => page.id));

/** The open tab, which falls back to Mirrors. */
export const volumeSearchSchema = tabSearchSchema(VOLUME_PAGES, "mirrors");
