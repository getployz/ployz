import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type { ConfigCommand } from "@ployz/sdk";
import { DATABASE_PRESETS, databaseCommand, passwordGenerator } from "./database-presets";

const snapshot = new URL("../../../../core/crates/ployz-store/tests/snapshots/database_templates.json", import.meta.url);
const environment = { project: null, environment: null };
const ids = { service: "00000000-0000-4000-8000-000000000003", volume: "00000000-0000-4000-8000-000000000004",
  environment, name: "db-2", volumeName: "db-2-data" };
const generate = { generate: true };

describe("databaseCommand", () => {
  // The CLI and agents build each preset's Batch in Rust; the dashboard's must match it but for the password, which
  // this browser seals instead of the Store making it.
  it.each(DATABASE_PRESETS.map((preset) => [preset.id, preset]))("writes %s's Batch as the CLI and agents do", (id, preset) => {
    const written = JSON.parse(readFileSync(snapshot, "utf8")) as Record<string, ConfigCommand>;
    expect(databaseCommand(preset, ids, generate)).toEqual({ ...written[id], environment });
  });

  it.each(DATABASE_PRESETS.map((preset) => [preset.id, preset]))("sends only %s's sealed password", (_, preset) => {
    const sealed = { sealedFor: "env", value: "AAAA", generated: passwordGenerator(preset) };
    const command = databaseCommand(preset, ids, sealed);
    const edit = command.command === "batch" ? command.commands[2] : undefined;
    const patch = edit?.command === "edit" ? edit.changes[0] : undefined;
    if (patch?.op !== "patch") throw new Error("expected one patch");
    const env = (patch.value as { env: Record<string, { value: unknown }> }).env;
    expect(env[preset.password]).toEqual({ value: { secret: sealed }, exported: true });
    expect(Object.values(env).map(({ value }) => value)).not.toContain(passwordGenerator(preset));
  });
});
