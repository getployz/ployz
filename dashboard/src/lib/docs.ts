/** Where Ployz's public site and docs live, and the Cloud that self-hosted installs default to. */
export const PLOYZ_ORIGIN = "https://ployz.dev";

/** A page of the public docs or site, from its path (`/docs/observe/metrics`). */
export const docsUrl = (path: string) => `${PLOYZ_ORIGIN}${path}`;

/** The self-hosting operator guide on GitHub, at one of its headings (`2-configure`). */
export const selfHostGuideUrl = (heading: string) =>
  `https://github.com/getployz/ployz/blob/main/dashboard/self-host/README.md#${heading}`;
