export const shortSha = (sha: string) => sha.slice(0, 7);

export const shortDigest = (digest: string) => shortSha(digest.replace(/^sha256:/, ""));
