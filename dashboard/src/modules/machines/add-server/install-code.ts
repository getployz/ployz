import { Schema } from "effect";
import { PLOYZ_ORIGIN } from "#/lib/docs";
import { StrictOrganizationSlug, Uuid } from "#/lib/schema";
import { INSTALL_ORIGIN } from "#/modules/machines/installer";

export const INSTALL_CODE_SERVERS_MAX = 100;

export const MintInstallCodeInput = Schema.Struct({
  organizationSlug: StrictOrganizationSlug,
  servers: Schema.Int.check(Schema.isBetween({ minimum: 1, maximum: INSTALL_CODE_SERVERS_MAX })),
});
export type MintInstallCodeInput = typeof MintInstallCodeInput.Type;

export const InstallCodeInput = Schema.Struct({ organizationSlug: StrictOrganizationSlug, id: Uuid });
export type InstallCodeInput = typeof InstallCodeInput.Type;

/** A minted code, and what its line names: the release this Cloud's SDK speaks, and this Cloud when it isn't Ployz's. */
export type InstallCode = {
  readonly id: string;
  readonly code: string;
  readonly servers: number;
  readonly expiresAt: string;
  readonly account: string;
  readonly ingressClosed: boolean;
  readonly cloudOrigin: string;
  readonly ployzVersion: string;
};

export type InstallCodeServer = {
  readonly connectedAt: string;
  readonly claimedAt: string | null;
  readonly joined: boolean;
  readonly name: string | null;
  readonly machineId: string | null;
};

export type InstallCodeProgress = {
  readonly claimed: number;
  readonly servers: readonly InstallCodeServer[];
};

export type InstallCodeLines = { readonly shell: string; readonly cloudInit: string };

/**
 * The line that installs the pinned release and adds the Server with `code`. It carries no key: the Server fetches the
 * key the code's fingerprint names and refuses any other, so the line can sit in shell history or user data.
 */
export function installCodeLines({ code, cloudOrigin, ployzVersion, ingressClosed }: Pick<InstallCode, "code" | "cloudOrigin" | "ployzVersion" | "ingressClosed">): InstallCodeLines {
  const cloud = cloudOrigin === PLOYZ_ORIGIN ? "" : ` --cloud-url '${cloudOrigin}'`;
  const closed = ingressClosed ? " --ingress-closed" : "";
  const shell = `curl -fsSL ${INSTALL_ORIGIN} | sh -s -- ${ployzVersion} join ${code}${cloud}${closed}`;
  return { shell, cloudInit: `#cloud-config\nruncmd:\n  - ${shell}` };
}

export type InstallStep = "connected" | "installing" | "cluster" | "online";

/** How far one Server got: it traded the code, then claimed its token to enroll, then joined. */
export function installStep(server: InstallCodeServer | undefined): InstallStep | null {
  if (server === undefined) return null;
  if (server.joined) return "online";
  return server.claimedAt === null ? "installing" : "cluster";
}
