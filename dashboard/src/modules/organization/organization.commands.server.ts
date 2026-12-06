import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { refused } from "#/lib/refusal";
import { defineCommand } from "#/modules/commands/define";
import { OrganizationName } from "#/modules/organization/organization-state";
import { renameOrganization } from "#/modules/organization/organization-state.server";

export const orgRename = defineCommand({
  name: "org_rename",
  personOnly: true,
  requires: "org:settings",
  path: ["org", "rename"],
  about: "Change the Organization's display name. Its slug, and so its URL, stays the same",
  title: "Rename the Organization",
  examples: ["ployz org rename \"Acme Corp\""],
  kind: "write",
  removes: false,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: ["name"],
  input: Schema.Struct({ name: OrganizationName.annotate({ description: "The new display name, up to 64 characters" }) }),
  output: Schema.Struct({ name: Schema.String }),
  render: "message",
  run: (caller, input) => renameOrganization(caller, { organizationSlug: caller.organization.slug, name: input.name }).pipe(
    Effect.map(({ name }) => ({ ok: true, output: { name }, message: `Renamed the Organization to ${name}.` }) as const),
    Effect.catchTag("Forbidden", (forbidden) => Effect.succeed(refused("forbidden", forbidden.message))),
  ),
});
