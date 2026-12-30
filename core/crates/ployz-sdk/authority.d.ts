/**
 * The statements a person's key signs and a Server verifies, as `ployz_core::authority` writes them, and the automatic
 * deploy rule a passkey answers. Browser code may import this entry: it runs ployz-core as WASM, with no native binding.
 */
export type {
  ApprovedChange,
  AutoDeployRule,
  BackupChange,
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
  PasskeyRuleStep,
  PasskeyVersions,
  PasskeyVersionStep,
  AddedFromGithub,
  GithubServiceSource,
  RuleInstall,
  RulesAsked,
} from "./generated/payloads";

import type {
  BackupChange,
  BucketRecord,
  ClientSealedValue,
  CommitApproval,
  CopyDraft,
  CopyTerms,
  JoinApproval,
  LoginTerms,
  Passkey,
  KeyMember,
  PasskeyDeviceDraft,
  PasskeyRemovalDraft,
  PasskeyVersions,
  KeyRef,
  PasskeyJoinDraft,
  PasskeyPublicKey,
  PlatformPurpose,
  PreviewRuleView,
  PrivateAccessTerms,
  Recover,
  RecoveryDeclaration,
  RequestedServiceSpec,
  RegistryAuth,
  RemovalTerms,
  RuleDraft,
  RulesAsked,
  RuleTerms,
  RuleView,
  SealedIdentity,
  SealedLogin,
  TrashIntoTerms,
  TrashTerms,
  MirrorStopDraft,
  MirrorStopTerms,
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

/** A backup `change` in the canonical form a passkey answers and a Server checks. Throws an Error for a malformed one. */
export function backupChangeBody(change: BackupChange): string;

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

/**
 * The host a login for the registry a person typed is kept under, and whether that registry is known not to run on
 * Ployz. For any other, a person says so before a login is sealed. Throws an Error for what names no registry.
 */
export function registryHost(typed: string): { host: string; hosted: boolean };

/** `login` sealed to the Cluster whose Sealing Key is `cluster`: it opens there only, to pull an image from `host`. */
export function sealLogin(cluster: string, host: string, login: RegistryAuth): SealedLogin;

/** The code a person reads for Device key `key` (64 lowercase hex digits). Throws an Error for any other key. */
export function deviceCode(key: string): string;

/** The code a person reads for a passkey's public key, by the same rule as a Device's. Throws an Error for a bad key. */
export function passkeyCode(key: PasskeyPublicKey): string;

/** The full code a person compares for a passkey's public key, as `ployz device approve` takes it. Throws an Error for a bad key. */
export function passkeyCheckCode(key: PasskeyPublicKey): string;

/**
 * One version of each of `asked.specs` a person's passkey signs in one prompt, for a Patch's Deploy: the bundle the
 * passkey answers and each step body a Server is handed with it. Each spec is one the browser landed on what it read from
 * the Servers itself, with every image by digest. With `rules`, the bundle's last steps are the automatic deploy rules
 * the Deploy signs again or a Service added from GitHub ships under, each to hand to the Servers with its `templates` once
 * the person saw its `summary`; one that changes no rule may leave nothing to sign. Throws an Error, before any bundle,
 * for no spec and no `rules`, a Service listed twice or an image by tag.
 */
export function patchVersions(asked: {
  cluster: string;
  namespace: string;
  specs: readonly RequestedServiceSpec[];
  operation: string;
  issued_at: number;
  expires_at: number;
  rules?: RulesAsked;
}): PasskeyVersions;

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
