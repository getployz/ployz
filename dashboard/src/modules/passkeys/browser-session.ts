import type { Signed } from "@ployz/sdk";
import { Schema } from "effect";
import { hex } from "#/lib/bytes";
import { type OnlyPasskey, type Opening, type Purpose, signingInput, signWithPasskey } from "./passkey-statement";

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

export const dropSession = (place: SessionPlace) => forgetSession(idOf(place));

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

/** Reads Cloud's clock ahead of a session's grant, so its passkey prompt waits on no round trip. */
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

export async function sessionFor(place: SessionPlace, only?: readonly OnlyPasskey[], now = Date.now(), opening: Opening = "step"): Promise<HeldSession | null> {
  const live = await liveSession(place, now);
  if (live !== null) return live;
  const issuedAt = await issuedNow();
  if (issuedAt === null) return null;
  const pair = await newKey();
  if (pair === null) return null;
  const publicKey = hex(await crypto.subtle.exportKey("raw", pair.publicKey));
  const { sessionGrantBody } = await import("@ployz/sdk/authority");
  const body = sessionGrantBody({ cluster: place.cluster, key: publicKey, issued_at: issuedAt });
  const grant = await signWithPasskey(body, "session", only, opening);
  const terms = decodeTerms(body);
  const session: HeldSession = {
    id: idOf(place), user: place.user, organization: place.organization, cluster: place.cluster, key: pair.privateKey, publicKey, grant, issuedAt: terms.issued_at, expiresAt: terms.expires_at,
  };
  await store.put(session).catch(() => undefined);
  changed();
  return session;
}

export async function signInSession(session: HeldSession, body: string, purpose: Purpose): Promise<Signed> {
  const signature = hex(await crypto.subtle.sign({ name: "Ed25519" }, session.key, signingInput(body, purpose)));
  return { body, signatures: [{ key: session.publicKey, signature }], session: session.grant };
}

export type Signer = "passkey" | "session";

export async function answerInSession(
  place: SessionPlace | null, draft: (signer: Signer) => string, purpose: Purpose, only?: readonly OnlyPasskey[],
): Promise<Signed> {
  const session = place === null ? null : await sessionFor(place, only);
  if (session !== null) return signInSession(session, draft("session"), purpose);
  return signWithPasskey(draft("passkey"), purpose, only);
}

export const answeredInSession = (signed: Pick<Signed, "session" | "proposal"> | null | undefined) =>
  signed?.session !== undefined || signed?.proposal?.session !== undefined;

const SESSION_OVER = ["approval expired", "session was ended", "session that approved", "takes no session", "session starts after"];

export const sessionOver = (message: string) => SESSION_OVER.some((words) => message.toLowerCase().includes(words));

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
  const end = await signInSession(session, endSessionBody(session.grant), "session");
  await forgetSession(session.id);
  return end;
}
