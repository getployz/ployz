import { READ_LIMITS } from "./policy.js";

export type ReadLimitHit = "installation" | "overall";

/**
 * The repositories Cloud got a code-reading token for within the window. Asking again for one of them costs nothing,
 * so retries and a restarted Cloud never reach a limit. It lives in this process alone: every Lambda instance keeps
 * its own, so the function's concurrency multiplies the limits.
 */
export function readLimit(now: () => number) {
  const read = new Map<string, { installationId: number; at: number }>();
  return {
    /** Counts the repository, or says which limit it would pass. A mint that then fails stays counted. */
    admit(installationId: number, repositoryId: number): ReadLimitHit | null {
      const at = now();
      for (const [key, entry] of read) if (at - entry.at >= READ_LIMITS.windowMs) read.delete(key);
      const key = `${installationId}:${repositoryId}`;
      if (!read.has(key)) {
        const ofInstallation = [...read.values()].filter((entry) => entry.installationId === installationId).length;
        if (ofInstallation >= READ_LIMITS.perInstallation) return "installation";
        if (read.size >= READ_LIMITS.overall) return "overall";
      }
      read.set(key, { installationId, at });
      return null;
    },
    size: () => read.size,
  };
}

export type ReadLimit = ReturnType<typeof readLimit>;
