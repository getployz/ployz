import type { ReceiptProof, SessionSigned, Signed } from "@ployz/sdk";
import { Schema } from "effect";
import { hex } from "#/lib/bytes";
import { isReceipt } from "#/lib/signed-schema";
import { type IdentityCard, type OnlyPasskey, passkeyAnswer, passkeyDeclined, passkeyPrompt, type Purpose, signingInput, statementChallenge } from "./passkey-statement";

export type SessionOwner = { readonly user: string; readonly organization: string };

export type SessionPlace = SessionOwner & { readonly cluster: string };

export type HeldSession = {
  readonly id: string;
  readonly user: string;
  readonly organization: string;
  readonly cluster: string;
  readonly key: CryptoKey;
  readonly publicKey: string;
  readonly grant: Signed;
  readonly issuedAt: number;
  readonly expiresAt: number;
};

export const SERVER_CLOCK_AHEAD_MARGIN_MS = 60_000;

export type SessionStore = {
  readonly get: (id: string) => Promise<HeldSession | undefined>;
  readonly all: () => Promise<HeldSession[]>;
  readonly put: (session: HeldSession) => Promise<void>;
  readonly delete: (id: string) => Promise<void>;
  readonly clear: () => Promise<void>;
  readonly cloudNow: () => Promise<number>;
  /** A Server's receipt that it saw `signed` while its session was live, or null when none gave one. */
  readonly witness: (organization: string, signed: SessionSigned) => Promise<ReceiptProof | null>;
};

const idOf = ({ user, organization, cluster }: SessionPlace) => `${user} ${organization} ${cluster}`;

const DATABASE = "ployz-session";
const SESSIONS = "sessions";

function opened(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(DATABASE, 1);
    request.onupgradeneeded = () => request.result.createObjectStore(SESSIONS, { keyPath: "id" });
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error("IndexedDB didn't open."));
  });
}

async function inSessions<T>(mode: IDBTransactionMode, call: (sessions: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  const database = await opened();
  try {
    return await new Promise<T>((resolve, reject) => {
      const transaction = database.transaction(SESSIONS, mode);
      const request = call(transaction.objectStore(SESSIONS));
      transaction.oncomplete = () => resolve(request.result);
      transaction.onerror = () => reject(transaction.error ?? new Error("IndexedDB refused the write."));
      transaction.onabort = () => reject(transaction.error ?? new Error("IndexedDB refused the write."));
    });
  } finally {
    database.close();
  }
}

const indexedSessions: SessionStore = {
  cloudNow: async () => (await import("./passkeys.functions")).cloudNowServerFn(),
  witness: async (organizationSlug, signed) => {
    const witnessed = await (await import("./passkeys.functions")).witnessBrowserSessionServerFn({
      data: { organizationSlug, signed: { kind: signed.kind, statement: JSON.stringify(signed.statement) } },
    });
    return witnessed.witnessed ? witnessed.receipt : null;
  },
  // SAFETY: only `put` writes this store, and only `HeldSession`s.
  get: (id) => inSessions("readonly", (sessions) => sessions.get(id)) as Promise<HeldSession | undefined>,
  // SAFETY: as `get`.
  all: () => inSessions("readonly", (sessions) => sessions.getAll()) as Promise<HeldSession[]>,
  put: async (session) => {
    await inSessions("readwrite", (sessions) => sessions.put(session));
  },
  delete: async (id) => {
    await inSessions("readwrite", (sessions) => sessions.delete(id));
  },
  clear: async () => {
    await inSessions("readwrite", (sessions) => sessions.clear());
  },
};

let store: SessionStore = indexedSessions;

export function keepSessionsIn(next: SessionStore) {
  const before = store;
  store = next;
  clock = null;
  return () => {
    store = before;
    clock = null;
  };
}

const listeners = new Set<() => void>();
let channel: BroadcastChannel | undefined;

function tabs() {
  if (channel === undefined) {
    channel = new BroadcastChannel(DATABASE);
    channel.onmessage = () => { for (const listener of listeners) listener(); };
  }
  return channel;
}

function changed() {
  tabs().postMessage("changed");
  for (const listener of listeners) listener();
}

export function onSessionChange(listener: () => void) {
  tabs();
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

const usable = (session: HeldSession, now: number) => now < session.expiresAt - SERVER_CLOCK_AHEAD_MARGIN_MS;

export async function forgetSession(id: string) {
  await store.delete(id).catch(() => undefined);
  changed();
}

export async function forgetAllSessions() {
  await store.clear().catch(() => undefined);
  changed();
}

export async function liveSession(place: SessionPlace, now = Date.now()): Promise<HeldSession | null> {
  const session = await store.get(idOf(place)).catch(() => undefined);
  if (session === undefined) return null;
  if (usable(session, now)) return session;
  await forgetSession(session.id);
  return null;
}

export async function liveSessionIn(owner: SessionOwner | null, now = Date.now()): Promise<HeldSession | null> {
  const sessions = await store.all().catch(() => []);
  return sessions.find((session) => usable(session, now) && session.user === owner?.user && session.organization === owner.organization) ?? null;
}

export async function forgetExpiredSessions(now = Date.now()) {
  const sessions = await store.all().catch(() => []);
  for (const session of sessions) if (!usable(session, now)) await forgetSession(session.id);
}

const decodeTerms = Schema.decodeUnknownSync(Schema.fromJsonString(Schema.Struct({ issued_at: Schema.Number, expires_at: Schema.Number })));

const CLOCK_FRESH_MS = 60_000;

let clock: { readonly cloud: number; readonly at: number } | null = null;
let reading: Promise<number | null> | null = null;

function cloudClock(): Promise<number | null> {
  if (clock !== null && performance.now() - clock.at < CLOCK_FRESH_MS) return Promise.resolve(Math.floor(clock.cloud + performance.now() - clock.at));
  reading ??= store.cloudNow().then((cloud) => {
    clock = { cloud, at: performance.now() };
    return cloud;
  }, () => null).finally(() => {
    reading = null;
  });
  return reading;
}

export function warmCloudClock() {
  void cloudClock();
}

async function issuedNow() {
  const local = Date.now();
  const cloud = await cloudClock();
  return cloud === null ? null : Math.min(cloud, local);
}

async function newKey(): Promise<CryptoKeyPair | null> {
  try {
    return await crypto.subtle.generateKey({ name: "Ed25519" }, false, ["sign"]);
  } catch {
    return null;
  }
}

async function withPasskey(body: string, purpose: Purpose, only: readonly OnlyPasskey[] | undefined, card: IdentityCard): Promise<Signed> {
  try {
    const challenge = await statementChallenge(body, purpose);
    return { body, signatures: [], assertions: [await (card === "skipped" ? passkeyPrompt(challenge, only) : passkeyAnswer(challenge, only))] };
  } catch (error) {
    throw passkeyDeclined(error);
  }
}

async function inSession(session: HeldSession, body: string, purpose: Purpose): Promise<Signed> {
  const signature = hex(await crypto.subtle.sign({ name: "Ed25519" }, session.key, signingInput(body, purpose)));
  return { body, signatures: [{ key: session.publicKey, signature }], session: session.grant };
}

async function sessionFor(place: SessionPlace, only: readonly OnlyPasskey[] | undefined, card: IdentityCard): Promise<HeldSession | null> {
  const live = await liveSession(place);
  if (live !== null) return live;
  const issuedAt = await issuedNow();
  if (issuedAt === null) return null;
  const pair = await newKey();
  if (pair === null) return null;
  const publicKey = hex(await crypto.subtle.exportKey("raw", pair.publicKey));
  const { sessionGrantBody } = await import("@ployz/sdk/authority");
  const body = sessionGrantBody({ cluster: place.cluster, key: publicKey, issued_at: issuedAt });
  const grant = await withPasskey(body, "session", only, card);
  const terms = decodeTerms(body);
  const session: HeldSession = {
    id: idOf(place), user: place.user, organization: place.organization, cluster: place.cluster, key: pair.privateKey, publicKey, grant, issuedAt: terms.issued_at, expiresAt: terms.expires_at,
  };
  await store.put(session).catch(() => undefined);
  changed();
  return session;
}

export type Signer = "passkey" | "session";

export type Signers = "passkey" | { readonly witnessed: SessionSigned["kind"] };

export type Ask<A> = {
  readonly owner: SessionOwner | null;
  readonly cluster: string | null;
  readonly purpose: Purpose;
  readonly passkeys?: readonly OnlyPasskey[];
  readonly card?: IdentityCard;
  readonly signers?: Signers;
  readonly answer: (signer: Signer, sign: (body: string) => Promise<Signed>) => A | Promise<A>;
};

export type Approval<A> = {
  readonly answer: A;
  readonly send: <R>(deliver: (answer: A) => Promise<R>) => Promise<R>;
};

const SESSION_OVER = ["approval expired", "session was ended", "session that approved", "takes no session", "session starts after"];

const sessionOver = (message: string) => SESSION_OVER.some((words) => message.toLowerCase().includes(words));

const OUTSIDE_SESSION = "a session may not approve";

async function inSessionWitnessed<A>(ask: Ask<A>, session: HeldSession): Promise<{ readonly answer: A } | null> {
  const { signers } = ask;
  const kind = signers === undefined || signers === "passkey" ? null : signers.witnessed;
  let unwitnessed = false;
  const answer = await ask.answer("session", async (body) => {
    const statement = await inSession(session, body, ask.purpose);
    if (kind === null) return statement;
    const receipt = await store.witness(session.organization, { kind, statement }).catch(() => null);
    if (!isReceipt(receipt)) {
      unwitnessed = true;
      return statement;
    }
    return { ...statement, witness: receipt };
  });
  return unwitnessed ? null : { answer };
}

export async function approve<A>(ask: Ask<A>): Promise<Approval<A>> {
  const place = ask.owner === null || ask.cluster === null ? null : { ...ask.owner, cluster: ask.cluster };
  const card = ask.card ?? "shown";
  const byPasskey = (shown: IdentityCard) => ask.answer("passkey", (body) => withPasskey(body, ask.purpose, ask.passkeys, shown));
  const session = place === null || ask.signers === "passkey" ? null : await sessionFor(place, ask.passkeys, card);
  const witnessed = session === null ? null : await inSessionWitnessed(ask, session);
  let answer = witnessed === null ? await byPasskey(session === null ? card : "shown") : witnessed.answer;
  let answeredInSession = witnessed !== null;
  return {
    get answer() {
      return answer;
    },
    send: async (deliver) => {
      try {
        return await deliver(answer);
      } catch (error) {
        if (!answeredInSession || !(error instanceof Error)) throw error;
        const over = sessionOver(error.message);
        if (!over && !error.message.toLowerCase().includes(OUTSIDE_SESSION)) throw error;
        if (over && place !== null) await forgetSession(idOf(place));
        answer = await byPasskey("shown");
        answeredInSession = false;
        return deliver(answer);
      }
    },
  };
}

export async function forgetIfSessionOver(owner: SessionOwner, message: string): Promise<boolean> {
  if (!sessionOver(message)) return false;
  const sessions = await store.all().catch(() => []);
  const owned = sessions.filter((session) => session.user === owner.user && session.organization === owner.organization);
  for (const session of owned) await store.delete(session.id).catch(() => undefined);
  if (owned.length > 0) changed();
  return owned.length > 0;
}

export async function endSession(session: HeldSession): Promise<Signed> {
  const { endSessionBody } = await import("@ployz/sdk/authority");
  const end = await inSession(session, endSessionBody(session.grant), "session");
  await forgetSession(session.id);
  return end;
}
