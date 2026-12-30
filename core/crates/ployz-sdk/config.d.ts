import type { ContainerObservation, EnvValue, Patch, PatchEdit, PatchLastRan, PatchOverlay, Place, RequestedServiceSpec, ResolvedServiceSpec, ServiceSettingInput, SignedLine, StagedFile, VolumeBirth } from './generated/payloads';
export type * from './generated/payloads';

export function parseServiceSetting<Field extends ServiceSettingInput['field']>(field: Field, value: unknown): Extract<ServiceSettingInput, { field: Field }>['value'];

/** One `.env` reader, shared with `ployz set --from-env-file`. Throws an Error whose message names the first bad line. */
export function parseEnvFile(text: string): Array<{ key: string; value: string }>;

/** The Engine's one region key rule: a region is 1 to 63 letters, digits, hyphens, underscores and dots. Returns the lowercase key; throws an Error whose message says the rule. */
export function parseRegion(value: string): string;

/** The region a new Environment starts in: the first Server's, by earliest `joined` time (milliseconds, a Server with none first), then lowest Machine Subnet. Pass every Server, with a `null` subnet for one whose record isn't read. A Server with no region label that is a region is in `default`, and one not read is left out. */
export function firstServerRegion(servers: ReadonlyArray<{ subnet: string | null; joined?: number | null; region: string | null }>): string;

/** The one rule for a region's display name: 1 to 40 characters on one line. Returns it trimmed; throws an Error whose message says the rule. */
export function parseRegionName(value: string): string;

/** What `${{ secret(…) }}`, `${{ keypair(…) }}` or `${{ uuid() }}` asks for, as the Store reads it: the length and the distinct characters, in ASCII order, to draw a secret from, the variable a keypair's public key goes in, or a version 4 UUID. Throws an Error whose message says the rule. */
export function parseGenerator(value: string): { length: number; alphabet: string } | { public: string } | { uuid: "v4" };

/** The private and public halves `${{ keypair(…) }}` makes from a 32-byte random `seed`, each in its encoding. */
export function makeKeypair(value: string, seed: Uint8Array): { secret: string; public: string };

/** Every `$${{` escape and closed `${{ [service.]KEY }}` reference in `text`, read by the Engine's one reference grammar, at `[from, to)` in string indexes. `service` is null for a bare `${{ KEY }}`; a removed Service reads as its `<deleted …>` token. */
export function templateTokens(text: string): Array<{ from: number; to: number } & ({ kind: "escape" } | { kind: "ref"; service: string | null; key: string })>;

/** The Namespace of `environment` in `project`: `{project}--{environment}`. Throws an Error whose message says the rule a name or their length broke. */
export function namespaceForPlace(project: string, environment: string): string;

/** Where `namespace` sits: an Environment of a Project, a preview, Ployz's own, or a bare name shown as it is. */
export function placeOf(namespace: string): Place;

/** The ID a Sealed value and a key's place name `namespace`'s Environment by, the same on every client. */
export function environmentId(namespace: string): string;

/** Which data Docker Volume `volume` holds when a Service mounts it with `birth`, or with none: what a backup of it is kept under. */
export function volumeOrigin(volume: string, birth: VolumeBirth | null): string;

/** Land `patch` on the specs of every copy the Servers that answered run in its Namespace, the way `ployz deploy` does. `complete` says every Server answered. `copies` are the copies `installed` came from, stopped ones too: a target is settled only once enough of them serve, and never without them. `lastRan` is what the Servers that didn't answer last ran, or null when nobody knows: a new Service deploys past them unless one ran its name or a hostname of it. `handed` are the Patches already deployed from this staging, the newest last: a value one of them set is what the next edit of its field counts from, landed yet or not. A conflict names an edit whose base someone else moved, copies that run different specs, or a Service no Server runs; nothing deploys while one stands. */
export function overlayPatch(patch: Patch, installed: ReadonlyArray<ResolvedServiceSpec>, complete: boolean, copies: ReadonlyArray<ContainerObservation>, lastRan?: PatchLastRan | null, handed?: ReadonlyArray<Patch>): PatchOverlay;

/** What the Servers `silent` last ran, by the `runtime_changes` frames of one that answered, up to its `ready`; null when it can't tell. */
export function lastRan(changes: ReadonlyArray<unknown>, silent: ReadonlyArray<string>, namespace: string): PatchLastRan | null;

/** The part of `patch` the Servers already run, whoever deployed it, from the same read {@link overlayPatch} takes: what can leave staging. Empty while a Server is unread. */
export function alreadyRuns(patch: Patch, installed: ReadonlyArray<ResolvedServiceSpec>, complete: boolean, copies: ReadonlyArray<ContainerObservation>): Patch;

/** `patch` with one change staged. A second edit of a field keeps the first one's `from`, and an edit back to it unstages the field. `ran` takes out what {@link alreadyRuns} answered. */
export function stagePatch(
  patch: Patch,
  action:
    | { stage: { service_id: string; name: string; edit: PatchEdit } }
    | { remove: { service_id: string; name: string } }
    | { unstage: { service_id: string } }
    | { put_new: { spec: RequestedServiceSpec } }
    | { drop_new: { name: string } }
    | { ran: { patch: Patch } },
): Patch;

/** `patch` as a link's fragment. */
export function patchFragment(patch: Patch): string;

/** The Patch a link's fragment carries. Throws an Error that says the link is damaged. */
export function patchFromFragment(fragment: string): Patch;

/** What a person reads before their passkey signs `patch` landed on `installed`, every line as `ployz deploy` words it: each field signed, Sealed values only as secrets, each URL's real host, and each secret a change hands to another Service. `sealedHere` holds the {@link sealedDigest} of each value this browser sealed, and `stopped` the specs of copies that stopped while another copy of their Service runs: a line names their Service when a change opens a secret of theirs. `replaced` holds the specs of older copies that still run beside the newest version. `handed` is as in {@link overlayPatch}. */
export function signedLines(patch: Patch, installed: ReadonlyArray<ResolvedServiceSpec>, complete: boolean, sealedHere: Iterable<string>, stopped?: ReadonlyArray<ResolvedServiceSpec>, replaced?: ReadonlyArray<ResolvedServiceSpec>, handed?: ReadonlyArray<Patch>): SignedLine[];

/** Every config file `patch` writes, whole and escaped, as `ployz deploy` prints it before signing: the lines between a long file's ends. */
export function stagedFiles(patch: Patch, installed: ReadonlyArray<ResolvedServiceSpec>, complete: boolean): StagedFile[];

/** The digest {@link signedLines} knows a Sealed value this browser sealed by. */
export function sealedDigest(value: EnvValue): string;

/** `patch`, staging as it stands now, less each change `staged` held that `shipped` deployed; a field someone staged again since keeps its new value, which then counts from the one that deployed. */
export function dropShipped(patch: Patch, staged: Patch, shipped: Patch): Patch;

/** A new Managed Volume's birth, which the Service spec that mounts it signs: first written on `first_on`, its nonce this browser's 16 random bytes, as `ployz service add --volume` mints one. */
export function volumeBirth(asked: { namespace: string; name: string; first_on: string; made_at: number; seed: Uint8Array }): VolumeBirth;

/** The Patch edits that make `running`, the spec a Service runs, into `kept`, a spec its Servers kept: a rollback staged as an ordinary change. Throws an Error when `kept` differs in a way no edit carries. */
export function editsTo(running: ResolvedServiceSpec, kept: ResolvedServiceSpec): PatchEdit[];
