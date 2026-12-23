import { READ_LIMITS } from "./policy.js";

/** A repository Cloud asked to read: when it last got a token, if it did, and how many requests for one are in flight. */
interface Read { installationId: number; grantedAt: number | null; minting: number }

/**
 * The repositories Cloud got a code-reading token for within the window. Asking again for one of them costs nothing,
 * so retries and a restarted Cloud never reach a limit. It lives in this process alone: every Lambda instance keeps
 * its own, so the function's concurrency multiplies the limits.
 */
export function readLimit(now: () => number) {
  const reads = new Map<string, Read>();
  const { windowMs, perInstallation, overall } = READ_LIMITS;
  const ofInstallation = (installationId: number, held: Iterable<Read> = reads.values()) => [...held].filter((read) => read.installationId === installationId);
  const counts = (installationId: number) => {
    const granted = [...reads.values()].filter((read) => read.grantedAt !== null);
    return { repositories_read: granted.length, installation_repositories_read: ofInstallation(installationId, granted).length };
  };
  /** When the first of these leaves the window, or soon when all are still in flight. */
  const secondsUntilOneFrees = (held: Iterable<Read>, at: number) => {
    const first = Math.min(...[...held].map((read) => read.grantedAt === null ? at : read.grantedAt + windowMs));
    return Math.max(1, Math.ceil((first - at) / 1000));
  };
  return {
    counts,
    /**
     * Holds a place for the repository while its token is minted, so parallel requests can't pass a limit together.
     * The caller settles it once: `granted` keeps the place for the window and says whether that is worth an alarm,
     * `failed` gives it back, since Cloud got no token.
     */
    take(installationId: number, repositoryId: number) {
      const at = now();
      for (const [key, read] of reads) if (read.minting === 0 && (read.grantedAt === null || at - read.grantedAt >= windowMs)) reads.delete(key);
      const key = `${installationId}:${repositoryId}`;
      let read = reads.get(key);
      if (read === undefined) {
        const siblings = ofInstallation(installationId);
        if (siblings.length >= perInstallation.refuse) return { full: "installation", retryAfterSeconds: secondsUntilOneFrees(siblings, at) } as const;
        if (reads.size >= overall.refuse) return { full: "overall", retryAfterSeconds: secondsUntilOneFrees(reads.values(), at) } as const;
        read = { installationId, grantedAt: null, minting: 0 };
        reads.set(key, read);
      }
      const held = read;
      held.minting++;
      return {
        full: null,
        granted() {
          const first = held.grantedAt === null;
          held.minting--;
          held.grantedAt = now();
          const { repositories_read, installation_repositories_read } = counts(installationId);
          return first && (installation_repositories_read >= perInstallation.alarm || repositories_read >= overall.alarm);
        },
        failed() {
          held.minting--;
          if (held.minting === 0 && held.grantedAt === null) reads.delete(key);
        },
      } as const;
    },
  };
}

export type ReadLimit = ReturnType<typeof readLimit>;
