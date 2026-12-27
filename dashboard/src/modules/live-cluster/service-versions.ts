/** What the Servers keep of what a Service ran: the versions a person signed, and what the last pushes ran. */
import type { ResolvedServiceSpec, Signed } from "@ployz/sdk";
import { editsTo } from "@ployz/sdk/config";
import { Option, Schema } from "effect";
import { shortSha } from "#/lib/short-sha";
import { ANSWER_MS, ask, type Fleet, within } from "./live-cluster";

type Kept = {
  readonly digest: string;
  readonly spec: ResolvedServiceSpec;
  /** Empty for a push no person signed. */
  readonly signed: ReadonlyArray<Signed>;
  /** The commit a push built it from. */
  readonly commit?: string;
  /** When a Server last made a copy of it, in Unix milliseconds. */
  readonly kept_at: number;
};

export type KeptVersion = Kept & {
  /** Whether no Server that answered holds the image its build made any more. */
  readonly buildGone: boolean;
};

const built = (image: string) => image.startsWith("ployz-build/");

/** The name a Server keeps a build under, which its image listing answers with. */
const retentionTag = (image: string) => image.replace("@sha256:", ":ployz-sha256-");

/** Every version a Server that answers keeps of `serviceId`, the last one run first. */
export async function readVersions(fleet: Fleet, serviceId: string): Promise<KeptVersion[]> {
  const read = <Answer>(machine: Fleet["reached"][number]["machine"], command: string, payload: Readonly<Record<string, string>>) =>
    within(ask<Answer>(machine, command, payload), ANSWER_MS).catch(() => null);
  const answers = await Promise.all(fleet.reached.map(async ({ machine }) => {
    const [kept, held] = await Promise.all([
      read<{ versions: Kept[] }>(machine, "list_service_versions", { service_id: serviceId }),
      read<{ images: Array<{ repo_tags: string[] }> }>(machine, "list_images", {}),
    ]);
    return { versions: kept?.versions ?? [], tags: held?.images.flatMap(({ repo_tags }) => repo_tags) ?? null };
  }));
  const joined = new Map<string, Kept>();
  for (const version of answers.flatMap(({ versions }) => versions).sort((left, right) => right.kept_at - left.kept_at)) {
    const newer = joined.get(version.digest);
    joined.set(version.digest, newer === undefined ? version : {
      ...newer, commit: newer.commit ?? version.commit, signed: newer.signed.length > 0 ? newer.signed : version.signed,
    });
  }
  const tags = answers.some((answer) => answer.tags === null) ? null : new Set(answers.flatMap((answer) => answer.tags ?? []));
  return [...joined.values()].map((version) => {
    const { image } = version.spec.container;
    return { ...version, buildGone: tags !== null && built(image) && !tags.has(retentionTag(image)) };
  });
}

/** `version` as a person knows it: the commit it was built from, or its digest. */
export const versionName = ({ commit, digest }: KeptVersion) => commit === undefined ? digest.slice(0, 19) : shortSha(commit);

const SignedAt = Schema.fromJsonString(Schema.Struct({ signed_at: Schema.Number }));

/** When a person signed `version`, or when a push last ran it. */
export const versionAt = ({ signed, kept_at }: KeptVersion) =>
  Option.match(Schema.decodeUnknownOption(SignedAt)(signed[0]?.body), { onNone: () => kept_at, onSome: (body) => body.signed_at });

/** Whether `running` is what `version` runs, so a rollback to it would change nothing. */
export function isRunning(running: ResolvedServiceSpec, version: KeptVersion) {
  try {
    return editsTo(running, version.spec).length === 0;
  } catch {
    return false;
  }
}
