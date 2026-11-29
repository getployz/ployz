import { Schema } from "effect";
import { PERMISSIONS, type Permission, reads } from "#/modules/organization/permissions";

/** `environment` is the one Config Store Environment a Deploy token may write, by ID, so its Project comes with it. */
export type TokenGrant = {
  readonly permissions: ReadonlyArray<Permission> | null;
  readonly environment: string | null;
};

export const TOKEN_PRESETS = ["read", "deploy", "full"] as const;

/** A token request: a Deploy token names its Environment, and its Project when several have that name. */
export type TokenPreset =
  | { readonly preset: "read" | "full" }
  | { readonly preset: "deploy"; readonly environment: string; readonly project?: string | undefined };

/** A preset once its Environment is found: the one it binds, by ID. */
export type BoundPreset = { readonly preset: "read" | "full" } | { readonly preset: "deploy"; readonly environmentId: string };

/** The Store's Environment name: a DNS label. */
export const EnvironmentName = Schema.String.check(Schema.isPattern(/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/));

/** The preset a token request names with its Environment, or why they don't go together. */
export const presetOf = (
  input: { readonly preset?: TokenPreset["preset"] | undefined; readonly environment?: string | undefined; readonly project?: string | undefined },
): { readonly ok: true; readonly preset: TokenPreset } | { readonly ok: false; readonly message: string } => {
  const preset = input.preset ?? "full";
  if (preset === "deploy") {
    // Any other name is looked up, so one that isn't a DNS label hears that no Environment has it.
    return input.environment === undefined || input.environment === ""
      ? { ok: false, message: "A Deploy token needs an Environment; pass `--env`." }
      : { ok: true, preset: { preset, environment: input.environment, project: input.project } };
  }
  return input.environment === undefined && input.project === undefined
    ? { ok: true, preset: { preset } }
    : { ok: false, message: "Only a Deploy token takes an Environment." };
};

export const FULL_GRANT: TokenGrant = { permissions: null, environment: null };

const READ_PERMISSIONS = PERMISSIONS.filter(reads);
const DEPLOY_PERMISSIONS = PERMISSIONS.filter((permission) => reads(permission) || permission === "changes:stage" || permission === "changes:deploy");

export const presetGrant = (choice: BoundPreset): TokenGrant => {
  switch (choice.preset) {
    case "read":
      return { permissions: READ_PERMISSIONS, environment: null };
    case "deploy":
      return { permissions: DEPLOY_PERMISSIONS, environment: choice.environmentId };
    case "full":
      return FULL_GRANT;
  }
};

const same = (left: ReadonlyArray<string>, right: ReadonlyArray<string>) =>
  left.length === right.length && left.every((value) => right.includes(value));

/**
 * `as` names who a full token acts as: "you" for the viewer's own, its owner for a teammate's. `place` is a Deploy
 * token's Environment as PROJECT/ENV, absent once that Environment is gone.
 */
export const grantLabel = (grant: TokenGrant, as = "you", place?: string): string => {
  if (grant.permissions === null) return `Full as ${as}`;
  if (same(grant.permissions, READ_PERMISSIONS)) return "Read only";
  if (same(grant.permissions, DEPLOY_PERMISSIONS)) return place === undefined ? "Deploy" : `Deploy ${place}`;
  return "Custom";
};

/** A token's refusal to write outside its Environment, worded as the Store words it. */
export const OUTSIDE_ENVIRONMENT = "This token can deploy only to the Environment it was made for.";

export const granted = (held: ReadonlyArray<Permission>, grant: TokenGrant): Permission[] =>
  grant.permissions === null ? [...held] : held.filter((permission) => grant.permissions?.includes(permission));
