import { Schema } from "effect";
import { PLOYZ_ORIGIN } from "#/lib/docs";
import { StrictOrganizationSlug, Uuid } from "#/lib/schema";
import { INSTALL_ORIGIN } from "#/modules/machines/installer";
import type { SetupFailure } from "./setup-failure";

export const INSTALL_CODE_SERVERS_MAX = 100;

export const MintInstallCodeInput = Schema.Struct({
  organizationSlug: StrictOrganizationSlug,
  servers: Schema.Int.check(Schema.isBetween({ minimum: 1, maximum: INSTALL_CODE_SERVERS_MAX })),
  /** Show the person's code a Server is still running, or one they copied that has room, instead of a new one. */
  resume: Schema.optionalKey(Schema.Boolean),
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
  /** The latest run's failure while it hasn't joined. */
  readonly failure: SetupFailure | null;
};

export type InstallCodeProgress = {
  readonly claimed: number;
  readonly servers: readonly InstallCodeServer[];
};

export type InstallCodeLines = { readonly shell: string; readonly cloudInit: string };

export type InstallLineOptions = {
  readonly hostDefaults?: boolean;
  /** Replace a distro Docker that's too old, with the person's consent. */
  readonly replaceDocker?: boolean;
};

/** Turns on apt's automatic security updates. Servers without apt skip it. */
const SECURITY_UPDATES = `if command -v apt-get >/dev/null 2>&1; then
  export DEBIAN_FRONTEND=noninteractive
  dpkg -s unattended-upgrades >/dev/null 2>&1 || { apt-get update -q && apt-get install -y -q unattended-upgrades; }
  printf '%s\\n' 'APT::Periodic::Update-Package-Lists "1";' 'APT::Periodic::Unattended-Upgrade "1";' > /etc/apt/apt.conf.d/20auto-upgrades
fi`;

/** Adds a 2 GB swapfile when the Server has no swap and its root disk has 10 GiB free. */
const SWAPFILE = `if [ -z "$(swapon --show --noheadings)" ] && [ ! -e /swapfile ] && [ "$(df -Pk / | awk 'NR==2 {print $4}')" -ge 10485760 ]; then
  if { fallocate -l 2G /swapfile || dd if=/dev/zero of=/swapfile bs=1M count=2048; } && chmod 600 /swapfile && mkswap /swapfile && swapon /swapfile; then
    grep -q '^/swapfile ' /etc/fstab || echo '/swapfile none swap sw 0 0' >> /etc/fstab
    mkdir -p /etc/sysctl.d && echo 'vm.swappiness=10' > /etc/sysctl.d/99-swappiness.conf
    sysctl -q -w vm.swappiness=10
  else
    rm -f /swapfile
  fi
fi`;

/**
 * The line that installs the pinned release and adds the Server with `code`. It carries no key: the Server fetches the
 * key the code's fingerprint names and refuses any other, so the line can sit in shell history or user data.
 * `hostDefaults` puts security updates and swap ahead of it in the user data.
 */
export function installCodeLines(
  { code, cloudOrigin, ployzVersion, ingressClosed }: Pick<InstallCode, "code" | "cloudOrigin" | "ployzVersion" | "ingressClosed">,
  { hostDefaults = false, replaceDocker = false }: InstallLineOptions = {},
): InstallCodeLines {
  const cloud = cloudOrigin === PLOYZ_ORIGIN ? "" : ` --cloud-url '${cloudOrigin}'`;
  const closed = ingressClosed ? " --ingress-closed" : "";
  const replace = replaceDocker ? " --replace-docker" : "";
  const shell = `curl -fsSL ${INSTALL_ORIGIN} | sh -s -- ${ployzVersion} join ${code}${cloud}${closed}${replace}`;
  const setup = hostDefaults ? [SECURITY_UPDATES, SWAPFILE].map((script) => `  - |\n${script.replace(/^/gm, "    ")}\n`).join("") : "";
  return { shell, cloudInit: `#cloud-config\nruncmd:\n${setup}  - ${shell}` };
}

export type InstallStep = "connected" | "installing" | "cluster" | "online";

/** How far one Server got: it traded the code, then claimed its token to enroll, then joined. */
export function installStep(server: InstallCodeServer | undefined): InstallStep | null {
  if (server === undefined) return null;
  if (server.joined) return "online";
  return server.claimedAt === null ? "installing" : "cluster";
}
