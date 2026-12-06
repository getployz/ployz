import type { ConfigCommand, DatabasePreset, EnvironmentRef, JsonValue } from "@ployz/sdk";
import { DATABASE_PRESETS } from "@ployz/sdk/database-presets";
import { DEFAULT_VOLUME_GB } from "./store-volumes";

export { DATABASE_PRESETS, type DatabasePreset };

// ponytail: the password is only read when the database first initializes its Volume; changing it later needs the
// database's own tooling too. No rotation: a sealed value stays until it is set by hand.
/**
 * What the preset's password is made from, as `secret` takes it. The browser makes the value and seals it, so Cloud
 * never sees it. A Copy or PR Environment gets its own at its first dashboard Deploy, so each New, empty Volume
 * initializes with a password of its own.
 */
export const passwordGenerator = (preset: DatabasePreset) => preset.env[preset.password] ?? "";

/** A Service Template as people read it: its preset's label, else its id. */
export const templateLabel = ({ id }: { id: string }) => DATABASE_PRESETS.find((preset) => preset.id === id)?.label ?? id;

/**
 * One Batch that creates the preset's Service and its Volume (managed, at the default limit, like any new Volume)
 * mounted at its data path, then sets its start command, healthcheck (at the default timeout) and variables. All of it
 * saves, or none. `password` is what the password variable's `secret` holds: the value sealed in the browser.
 */
export function databaseCommand(preset: DatabasePreset, target: {
  service: string; volume: string; environment: EnvironmentRef; name: string; volumeName: string;
}, password: JsonValue): ConfigCommand {
  const { service, volume, environment, name, volumeName } = target;
  const env = Object.fromEntries(Object.entries(preset.env)
    .map(([key, value]) => [key, { value: key === preset.password ? { secret: password } : value, exported: true }]));
  const settings = { healthcheck: { command: preset.healthcheck }, env };
  return {
    command: "batch",
    environment,
    commands: [
      // The Store checks the ids are UUIDs.
      { command: "create_service", id: service, environment, name, image: preset.image, template: { id: preset.id, version: preset.version } },
      { command: "create_volume", id: volume, environment, name: volumeName,
        storage: { kind: "provisioned", maximumBytes: Number(DEFAULT_VOLUME_GB) * 1_000_000_000 }, mounts: [{ service: name, path: preset.dataPath }] },
      { command: "edit", environment, expect: null, changes: [{ op: "patch", path: name,
        value: preset.startCommand === undefined ? settings : { startCommand: preset.startCommand, ...settings } }] },
    ],
  };
}
