// The only forms a release is published in: `X.Y.Z` and `X.Y.Z-beta.N`.
const VERSION = /^(\d+)\.(\d+)\.(\d+)(?:-beta\.(\d+))?$/u;

function versionParts(version: string) {
  const match = VERSION.exec(version);
  if (match === null) return null;
  // A release sorts after every beta of it.
  return [match[1], match[2], match[3], match[4] ?? Infinity].map(Number);
}

/** Negative when `left` is older, zero when equal, positive when newer; null when either isn't a published version. */
export function compareVersions(left: string, right: string) {
  const a = versionParts(left);
  const b = versionParts(right);
  if (a === null || b === null) return null;
  const index = a.findIndex((part, at) => part !== b[at]);
  return index === -1 ? 0 : (a[index] ?? 0) - (b[index] ?? 0);
}

const FIRST_MINOR_LINE = 4;
const PRE_MINOR_LINES = "v0";

export function releaseLine(version: string) {
  const parts = versionParts(version);
  if (parts === null) return null;
  const [major, minor] = parts;
  if (major !== 0) return `v${major}`;
  return minor !== undefined && minor >= FIRST_MINOR_LINE ? `v0.${minor}` : PRE_MINOR_LINES;
}
