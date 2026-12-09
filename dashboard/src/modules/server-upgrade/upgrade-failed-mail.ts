import { serverLink } from "#/modules/mail/cloud-link";
import type { MailContent } from "#/modules/mail/layout";
import { type FinalOutcome, type UpgradeTrigger, whereLeft } from "#/modules/server-upgrade/server-upgrade";

export type UpgradeFailure = {
  readonly machineId: string;
  readonly name: string;
  readonly trigger: UpgradeTrigger;
  /** Empty when the attempt predates daemon versions. */
  readonly fromVersion: string;
  readonly targetVersion: string | null;
  readonly outcome: Exclude<FinalOutcome, "succeeded">;
  readonly stage: string | null;
  readonly error: string | null;
};

export type UpgradeFailedMail = {
  readonly organization: { readonly name: string; readonly slug: string };
  readonly failures: readonly [UpgradeFailure, ...UpgradeFailure[]];
  readonly origin: string;
};

/** One email per Rollout that didn't finish, naming every Server whose attempt didn't succeed. */
export function upgradeFailedMail({ organization, failures, origin }: UpgradeFailedMail): Omit<MailContent, "unsubscribe"> {
  const [first] = failures;
  const one = failures.length === 1;
  const servers = one ? first.name : `${failures.length} servers`;
  const release = failures.find((failure) => failure.targetVersion !== null)?.targetVersion ?? null;
  const ended = failures.some((failure) => failure.outcome === "unknown") ? "may not have upgraded" : "didn't upgrade";
  const automatic = failures.some((failure) => failure.trigger === "automatic");
  const stopped = `Ployz stopped the ${automatic ? "automatic " : ""}upgrade in ${organization.name}.`;
  const skip = release === null || !automatic ? null : `Automatic upgrades skip ${release} until a newer release is out or you upgrade a server to it yourself.`;
  return {
    subject: release === null ? `${servers} ${ended}` : `${servers} ${ended} to ${release}`,
    preview: one ? `${whereLeft(first)}.` : stopped,
    title: `${servers} ${ended}`,
    paragraphs: [[stopped, skip].filter((line) => line !== null).join(" ")],
    action: one
      ? { label: "View server", url: serverLink(origin, organization.slug, first.machineId) }
      : { label: "View servers", url: serverLink(origin, organization.slug) },
    facts: failures.map((failure) => ({ label: failure.name, value: whereLeft(failure) })),
    reason: `You're getting this as a member of ${organization.name} on Ployz.`,
  };
}

const sampleFailure = (machineId: string, name: string, overrides: Partial<UpgradeFailure>): UpgradeFailure => ({
  machineId,
  name,
  trigger: "automatic",
  fromVersion: "0.2.5",
  targetVersion: "0.2.6",
  outcome: "failed",
  stage: "readiness",
  error: "readiness timed out; restored 0.2.5",
  ...overrides,
});

/** Previews: the usual one Server, and three to show every ending. */
export const upgradeFailedSamples = (origin: string) => ({
  "upgrade-failed.one": upgradeFailedMail({
    organization: { name: "Acme", slug: "acme" },
    failures: [sampleFailure("a".repeat(32), "web-1", {})],
    origin,
  }),
  "upgrade-failed.three": upgradeFailedMail({
    organization: { name: "Acme", slug: "acme" },
    failures: [
      sampleFailure("a".repeat(32), "web-1", {}),
      sampleFailure("b".repeat(32), "web-2", { outcome: "interrupted", stage: "restarting", error: null }),
      sampleFailure("c".repeat(32), "worker-1", { outcome: "unknown", stage: "activating", error: null }),
    ],
    origin,
  }),
});
