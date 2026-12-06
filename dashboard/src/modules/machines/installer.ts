/** Where Ployz is installed from, and where the daemon reads its Release Channel pointers (core `RELEASE_CHANNEL_URL`). */
export const INSTALL_ORIGIN = "https://ployz.sh";

/** The line that installs or updates Ployz on the machine that runs it. */
export const INSTALL_COMMAND = `curl -fsSL ${INSTALL_ORIGIN} | sh`;

/** What a Server on an older management protocol runs to upgrade, from a computer that reaches it over SSH. */
export const SSH_UPGRADE = `${INSTALL_COMMAND}\nployz server upgrade stable SERVER --connect ssh://USER@HOST`;
