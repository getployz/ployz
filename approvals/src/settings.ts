import type { Settings } from "../build/settings.ts";

declare const __SETTINGS__: Settings;

/** Fixed when the page is built: no request or address changes them. */
export const SETTINGS: Settings = __SETTINGS__;
