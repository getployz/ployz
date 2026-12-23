/**
 * The statements a person's key signs and a Server verifies, as `ployz_core::authority` writes them, and the automatic
 * deploy rule a passkey answers. Browser code may import this entry: it runs ployz-core as WASM, with no native binding.
 */
export type {
  ApprovedChange,
  AutoDeployRule,
  BucketRecord,
  BuildPolicy,
  CommitApproval,
  CopyDraft,
  CopyTerms,
  GithubSource,
  HolderRef,
  JoinApproval,
  LoginApproval,
  LoginTerms,
  Passkey,
  KeyMember,
  PasskeyDeviceDraft,
  PasskeyRemovalDraft,
  KeyRef,
  PasskeyJoinDraft,
  PayloadDigest,
  PreviewSummary,
  PrivateAccessApproval,
  PrivateAccessTerms,
  ProposalApproval,
  ProposalRef,
  ProposalStep,
  Recover,
  RecoveryDeclaration,
  RemovalApproval,
  RemovalTerms,
  RegistrySource,
  RuleDraft,
  RuleImageView,
  RuleServiceSummary,
  RuleService,
  RuleSource,
  RuleSummary,
  RuleTerms,
  ServiceBirth,
  Signed,
  SignerKey,
  SkippedHolder,
  SourceNeed,
  SourceSummary,
  StepDigest,
  StepKind,
  TrashAction,
  TrashApproval,
  TrashIntoApproval,
  TrashIntoTerms,
  TrashTerms,
  MirrorStopDraft,
  MirrorStopStep,
  MirrorStopTerms,
  VersionsDraft,
  VersionStep,
  PasskeyVersions,
  PatchVolume,
  PatchVolumes,
  PasskeyVersionStep,
} from "./generated/payloads";

import type {
  BucketRecord,
  ClientSealedValue,
  CommitApproval,
  ContainerObservation,
  CopyDraft,
  CopyTerms,
  HeldContainer,
  JoinApproval,
  LoginTerms,
  MachineDetails,
  Parent,
  Passkey,
  KeyMember,
  PasskeyDeviceDraft,
  PasskeyRemovalDraft,
  PasskeyVersions,
  PatchVolumes,
  KeyRef,
  PasskeyJoinDraft,
  PasskeyPublicKey,
  PlatformPurpose,
  PlanView,
  PreviewRuleView,
  PrivateAccessTerms,
  Recover,
  RecoveryDeclaration,
  RequestedServiceSpec,
  RegistryAuth,
  RegistrySource,
  RemovalTerms,
  RuleDraft,
  RuleImageView,
  RuleSourceView,
  RuleTerms,
  RuleView,
  SealedIdentity,
  SealedLogin,
  Signed,
  SourceNeed,
  TrashIntoTerms,
  TrashTerms,
  MirrorStopDraft,
  MirrorStopTerms,
  VersionsDraft,
} from "./generated/payloads";

/** The generation that turns `view`'s kept rule off, signed as `terms.signer` at `terms.issued_at`. Throws when no rule is on. */
export function autoDeployRuleEndBody(view: RuleView, terms: Pick<RuleTerms, "issued_at" | "signer"> & { rule: string }): RuleDraft;

/**
 * The preview rule a passkey answers for the Store's `preview_rule` view: every Git Service of the repository builds under
 * it, every Service that runs an image runs it pinned by digest, and each preview opens the start-from's Sealed values.
 * The kept rule's next generation when it is for the same repository and start-from. `terms.machines` are the Servers
 * previews run on; `terms.new_rule` is 16 random bytes from this browser. `view.pins` holds the digest each tag the
 * view runs pins to, as Cloud looked it up. Throws an Error naming a Service no preview rule can cover, such as a tag
 * with no pin.
 */
export function previewRuleBody(view: PreviewRuleView & { readonly pins?: Readonly<Record<string, string>> }, terms: RuleTerms): RuleDraft;

/** The generation that turns `view`'s kept preview rule off. Throws when previews are off. */
export function previewRuleEndBody(view: PreviewRuleView, terms: Pick<RuleTerms, "issued_at" | "signer">): RuleDraft;

/**
 * The approval of one commit for one preview a passkey answers, in canonical form, as each Server reads it: `commit`
 * builds and runs in the preview Namespace `namespace` under generation `generation` of preview rule `rule`. Throws
 * an Error for a field that isn't one, such as a commit that isn't 40 hex digits.
 */
export function commitApprovalBody(approval: CommitApproval): string;

/**
 * The Private Access approval a passkey answers for `terms`, in canonical form: the auth key sealed to the Cluster in
 * this browser, bound by its digest, which ployz-core takes here as the Servers do. Throws an Error for malformed terms.
 */
export function privateAccessApprovalBody(terms: PrivateAccessTerms): string;

/**
 * The Trash approval a passkey answers for `terms`, in canonical form: the one Server and the exact entries it restores or
 * empties, sorted and each once, by the ployz-core code the Servers run. Throws an Error for malformed terms.
 */
export function trashApprovalBody(terms: TrashTerms): string;

/**
 * The approval a passkey answers for `terms`, in canonical form: one Server's Trash entry made the data of the new
 * Volume `into`, born as `birth`, by the ployz-core code the Servers run. Throws an Error for malformed terms.
 */
export function trashIntoApprovalBody(terms: TrashIntoTerms): string;

/** `declaration` in the canonical form its holder signs and a Server checks. Throws an Error for a malformed one. */
export function recoveryDeclarationBody(declaration: RecoveryDeclaration): string;

/** `recover` in the canonical form a trusted key signs and a Server checks. Throws an Error for a malformed one. */
export function recoverBody(recover: Recover): string;

/** A bucket `record` in the canonical form a passkey answers and a Server checks. Throws an Error for a malformed one. */
export function bucketRecordBody(record: BucketRecord): string;

/**
 * The approval of one Server's removal a passkey answers for `terms`, in canonical form, by the ployz-core code the
 * Servers run. Throws an Error for malformed terms.
 */
export function removalApprovalBody(terms: Omit<RemovalTerms, "operation"> & { operation: string }): string;

/**
 * A sign-in to `terms.hostname` behind a Ployz login, which a passkey answers, in canonical
 * form, by the ployz-core code the Servers run. Usable for two minutes from `terms.issued_at`. Throws an Error for
 * malformed terms.
 */
export function loginApprovalBody(terms: LoginTerms): string;

/**
 * The removal of the Mirror `terms.slot` of `terms.volume` on `terms.mirror_machine`, as the one step of a bundle a passkey
 * answers under `terms.operation`, open from `issued_at` to `expires_at` (milliseconds since the epoch): the bundle to
 * answer and the step body both Servers are handed with it. Throws an Error for malformed terms.
 */
export function mirrorStopStep(terms: MirrorStopTerms): MirrorStopDraft;


/**
 * A restore of the point `terms.point` of `terms.source` into the new Volume `terms.into` on `terms.machine`, as the one
 * step of a bundle a passkey answers under `terms.operation`, open from `issued_at` to `expires_at` (milliseconds since
 * the epoch): the bundle to answer and the step body the Server is handed with it. `terms.birth.nonce` is 16 random
 * bytes from this browser. Send it with `volumeSwitch(machine, { command: "seed_copy", payload })`, then write
 * `record_restore` with the signed step once the Server answers. Throws an Error for malformed terms.
 */
export function copyStep(terms: CopyTerms): CopyDraft;

/**
 * The waiting `join` as the one step of a bundle a passkey answers under `operation`, open from `issuedAt` to `expiresAt`
 * (milliseconds since the epoch): the bundle to answer, and the step body a Server is handed with it, each in canonical
 * form, as the Servers check them. Throws an Error for a malformed join.
 */
export function passkeyJoinStep(join: JoinApproval, operation: string, issuedAt: number, expiresAt: number): PasskeyJoinDraft;

/**
 * Trusting the Device `asked.key` on each of `asked.members`, as the one step of a bundle a passkey answers under
 * `asked.operation`, open from `issued_at` to `expires_at` (milliseconds since the epoch): the bundle to answer, the step
 * body each Server is handed with it, and the Device's full code taken from the key the step names, which the person
 * compares with their terminal. Throws an Error for malformed input.
 */
export function passkeyDeviceStep(asked: {
  cluster: string;
  key: string;
  members: readonly KeyMember[];
  operation: string;
  issued_at: number;
  expires_at: number;
}): PasskeyDeviceDraft;

/**
 * Trusting another person's passkey on each of `asked.members`, as `passkeyDeviceStep` trusts a Device: the step each
 * Server is handed, the bundle an owner or admin's passkey answers, and the passkey's full code. Throws an Error for
 * malformed input.
 */
export function passkeyPasskeyStep(asked: {
  cluster: string;
  passkey: Passkey;
  members: readonly KeyMember[];
  operation: string;
  issued_at: number;
  expires_at: number;
}): PasskeyDeviceDraft;

/**
 * Removing each of `asked.keys` from every Server for good, as the steps of one bundle the person's passkey answers.
 * Throws an Error for malformed input.
 */
export function passkeyRemovalSteps(asked: {
  cluster: string;
  keys: readonly KeyRef[];
  operation: string;
  issued_at: number;
  expires_at: number;
}): PasskeyRemovalDraft;

/**
 * One version of each of `asked.services` a person's passkey signs in one prompt: the bundle to answer, each step body
 * with the births and image the Store records beside it, and the lines the person reads, each by the ployz-core code the
 * Servers run. With `source`, the bundle's last step is the Environment's automatic deploy rule for `source.target`,
 * unless the kept rule already approves it or was ended; null when that leaves nothing to sign. `pins` maps each tag image to the `tag@sha256:…` it runs as, which `pinImages` looks up. `seed` is 16
 * random bytes from this browser. `against` is what each mount is compared with, with `parents` as the Store's parent
 * query returns them. `confirm` lists the mounts the person's answer says yes to. Throws an
 * Error, before any bundle, for a tag with no pin, a pin that isn't the tag itself by digest, a Git Service with no
 * commit, a Volume from another environment, or data from before births that nothing vouches for.
 */
export function versionSteps(asked: {
  cluster: string;
  namespace: string;
  volumes?: PlanView["volumes"];
  /** First Server for fresh exclusive Provisioned volumes outside the rule's own births. */
  first_on?: string;
  services: readonly RequestedServiceSpec[];
  pins?: Readonly<Record<string, string>>;
  operation: string;
  issued_at: number;
  expires_at: number;
  seed: readonly number[];
  against: Against;
  source?: SourceAsked;
  /**
   * Where each Git Service of `services` builds from, with the latest commit of its branch, which the review shows. One
   * the Source step's rule covers builds under it; any other is signed as that commit.
   */
  commits?: readonly CommitAsked[];
  /**
   * The commits a person picks, one per Service that builds them, each signed after the rule's step under the rule
   * `source` drafts, else the live rule `source.rule` keeps. Throws an Error when no live rule builds one.
   */
  selected?: readonly { commit: string; builder_service: string; run_services: readonly string[] }[];
}): VersionsDraft | null;

/** A Git Service's source as the Store relays it, and the latest commit of its branch as Cloud last saw it. */
export type CommitAsked = { source: RuleSourceView; commit: string };

/**
 * What a Save of the Store's staged rule `view` needs for its Source step, read from the view alone before any Server or
 * passkey is reached: `"none"` when the rule was ended, no pushed Service builds from one branch, or the kept rule
 * approves what a push deploys wherever it may place it; `"servers"` when the kept rule approves the settings and only
 * the Servers it names may be out of date; `"rule"` otherwise. Throws an Error for a malformed view.
 */
export function sourceNeed(view: RuleView): SourceNeed;

/**
 * The branch a Deploy that builds `building` signs the rule for when none is kept or the person ended it: the kept
 * rule's branch when one of them builds from it, else the first one's. Null while a live rule is kept. Throws an Error
 * for a malformed view.
 */
export function reopens(view: RuleView, building: readonly string[]): PushBranch | null;

/**
 * What a Source step drafts the rule from, as the Store's rule view gives it: the kept rules, where each Service builds
 * from, the settings a push deploys, every Server of the Cluster by ID, and the repository owner's GitHub ID. The builder
 * is the kept rule's when absent, else Ployz's own release.
 */
export type SourceAsked = {
  rules: readonly Signed[];
  sources: readonly RuleSourceView[];
  /** The Saved Services that run a registry's image, which a registry rule deploys. */
  images?: readonly RuleImageView[];
  target: readonly RequestedServiceSpec[];
  machines: readonly string[];
  owner_id: number;
  builder?: { ref: string; sha: string };
  /**
   * The branch, or registry repository, the person turns automatic deploys on for: its rule's next generation, and one
   * they ended starts again.
   */
  on?: PushBranch | PushImages;
};

/** A branch a rule follows: the repository's GitHub ID and the branch's name. */
export type PushBranch = { repository_id: number; branch: string };

/** A registry repository whose every pushed image a rule deploys. */
export type PushImages = { registry: RegistrySource };

/**
 * What each mount is compared with: each Service's last approved version, the keys one enforcing Server trusts, the
 * mounts of the Namespace's Containers as the Servers that answered list them, and each Server that didn't answer, by name.
 */
export type Against = {
  parents?: Readonly<Record<string, Parent>>;
  trusted: Pick<MachineDetails, "devices" | "passkeys" | "grants">;
  containers: readonly HeldContainer[];
  unanswered?: readonly string[];
};

/**
 * The key an install line carries for `passkey` (`pk1_…`), as the installer and `ployz key add` read it: a fresh Server
 * trusts it to found or join its Cluster. Throws an Error for a malformed passkey.
 */
export function installKey(passkey: Passkey): string;

/** Why `value` can't be sealed as variable `key`, in words a person reads, or null. */
export function sealedValueProblem(key: string, value: string): string | null;

/**
 * `plaintext` sealed as variable `key` of `identity`'s Service to the Cluster's Sealing Key `recipient` (base64), as the
 * CLI and the Store seal it and a Server opens it. Throws an Error for a value `sealedValueProblem` refuses or a bad key.
 */
export function sealValue(recipient: string, identity: SealedIdentity, key: string, plaintext: string): ClientSealedValue;

/** `plaintext` sealed for `purpose` to the Cluster whose Sealing Key is `cluster`: it opens for that purpose there only. */
export function sealPlatform(cluster: string, purpose: PlatformPurpose, plaintext: string): string;

/** `login` sealed to the Cluster whose Sealing Key is `cluster`: it opens there only, to pull an image from `host`. */
export function sealLogin(cluster: string, host: string, login: RegistryAuth): SealedLogin;

/** The code a person reads for Device key `key` (64 lowercase hex digits). Throws an Error for any other key. */
export function deviceCode(key: string): string;

/** The full code a person compares for Device key `key`, as its own terminal shows it. Throws an Error for a bad key. */
export function deviceCheckCode(key: string): string;

/** The code a person reads for a passkey's public key, by the same rule as a Device's. Throws an Error for a bad key. */
export function passkeyCode(key: PasskeyPublicKey): string;

/** The full code a person compares for a passkey's public key, as `ployz device approve` takes it. Throws an Error for a bad key. */
export function passkeyCheckCode(key: PasskeyPublicKey): string;

/**
 * One version of each of `asked.specs` a person's passkey signs in one prompt, for a Patch's Deploy: the bundle the
 * passkey answers and each step body a Server is handed with it. Each spec is one the browser landed on what it read from
 * the Servers itself, with every image by digest. Throws an Error, before any bundle, for no spec, a Service listed twice
 * or an image by tag.
 */
export function patchVersions(asked: {
  cluster: string;
  namespace: string;
  specs: readonly RequestedServiceSpec[];
  operation: string;
  issued_at: number;
  expires_at: number;
}): PasskeyVersions;

/**
 * Each of `asked.specs` with a birth minted for every Volume that is new, and what each other Volume holds. A birth that
 * came with the Patch is data that may exist, never new. `containers` is every Container the Servers list, `first_on` the
 * Server each new managed Volume begins on, by the name its spec declares, and `seed` 16 random bytes. Refuse new
 * Services while a Server is silent, since that one may hold the data. Throws an Error for a Volume born in another
 * Namespace, or a new managed Volume with no first Server.
 */
export function patchVolumes(asked: {
  namespace: string;
  specs: readonly RequestedServiceSpec[];
  containers: readonly ContainerObservation[];
  first_on: Readonly<Record<string, string>>;
  made_at: number;
  seed: readonly number[];
}): PatchVolumes[];

/** The key a browser connects with this visit, from its 32 random bytes, which never leave the page. */
export function browserKey(secret: Uint8Array): number[];

/** A fresh 32-byte `nonce` sealed to the Cluster's Sealing key `cluster` for this browser's connection key, which only a Server holding the key opens, and only over this browser's connection. */
export function sealClusterProof(cluster: string, secret: Uint8Array, nonce: Uint8Array): string;

/** The `ployz1:` capability this browser connects to the Server `identity` (its hex Management Identity) with. */
export function managementCapability(identity: string, secret: Uint8Array): string;

/**
 * Trusting this browser's `key` at `scope` on each of `members` until `key_expires_at`, as the one step of a bundle the
 * person's passkey answers. The key only connects, never signs, and lives one visit at most. Throws an Error for
 * malformed input.
 */
export function passkeyBrowserStep(asked: {
  cluster: string;
  key: readonly number[];
  scope: "read_only" | "operator";
  key_expires_at: number;
  members: readonly KeyMember[];
  operation: string;
  issued_at: number;
  expires_at: number;
}): PasskeyDeviceDraft;

/**
 * Trusting this browser's `key` to read on each of `asked.members`, as `passkeyBrowserStep` trusts it for a visit. It
 * never changes anything or opens a Sealed value, and lives up to 30 days, so a page can read the Servers without a
 * passkey prompt each time. Throws an Error for malformed input.
 */
export function passkeyReaderStep(asked: {
  cluster: string;
  key: readonly number[];
  key_expires_at: number;
  members: readonly KeyMember[];
  operation: string;
  issued_at: number;
  expires_at: number;
}): PasskeyDeviceDraft;

/** The WebAuthn challenge a passkey answers to approve `bundle`, one of the drafts above. Throws an Error for anything but a bundle. */
export function bundleChallenge(bundle: string): Uint8Array<ArrayBuffer>;
