import type { KeyMember, Passkey, Patch } from "@ployz/sdk";
import { Refusal } from "./refusal.ts";
import { plain } from "./text.ts";

/** Where Cloud says a Cluster's Servers are. A hint only: each one proves the pinned Cluster key before it's believed. */
export type Home = {
  readonly cluster: string;
  readonly servers: ReadonlyArray<{ readonly name: string; readonly identity: string }>;
  readonly members: ReadonlyArray<KeyMember>;
};
export type DeployRequest = Home & {
  readonly kind: "deploy";
  readonly patch: Patch;
  readonly pins: Readonly<Record<string, string>>;
  /** The Server each new Volume starts on, by the Volume's name. The page makes the Volume and shows the Server. */
  readonly first_on: Readonly<Record<string, string>>;
};
export type TrustRequest = Home & {
  readonly kind: "trust";
  readonly label: string | null;
  readonly key: { readonly computer: string } | { readonly person: Passkey };
};
export type ApprovalRequest = DeployRequest | TrustRequest;

const CLUSTER_KEY = /^[A-Za-z0-9+/]{43}=$/u;
const IDENTITY = /^[0-9a-f]{64}$/u;

const KEY_BYTES = 32;
const isByte = (value: unknown): value is number => Number.isInteger(value) && Number(value) >= 0 && Number(value) <= 255;

/** Whether `text` has the shape of a Cluster's Sealing Key, as `ployz device pin` prints one. */
export const isClusterKey = (text: string) => CLUSTER_KEY.test(text);

type Fields = Readonly<Record<string, unknown>>;

const unreadable = (why: string) => new Refusal("This page can't read the request", [why], "Go back to Ployz Cloud and ask again.");

function fields(value: unknown, known: readonly string[], what: string): Fields {
  if (typeof value !== "object" || value === null || Array.isArray(value)) throw unreadable(`${what} is damaged.`);
  const extra = Object.keys(value).find((key) => !known.includes(key));
  if (extra !== undefined) throw unreadable(`${what} holds “${plain(extra)}”, which this page doesn't know.`);
  return value as Fields;
}

function list(value: unknown, what: string): readonly unknown[] {
  if (!Array.isArray(value)) throw unreadable(`${what} is damaged.`);
  return value;
}

function text(value: unknown, what: string): string {
  if (typeof value !== "string") throw unreadable(`${what} is damaged.`);
  return value;
}

const texts = (value: unknown, what: string): Readonly<Record<string, string>> =>
  Object.fromEntries(Object.entries(value ?? {}).map(([key, entry]) => [key, text(entry, what)]));

/**
 * A person's passkey made on `domain`. Servers check an answer against the domain signed here, so only this page can ever
 * use it: one that was made elsewhere and only says otherwise answers for its own domain, and they refuse it.
 */
function passkey(value: unknown, domain: string): Passkey {
  const key = fields(value, ["credential_id", "public_key", "account", "relying_party"], "The passkey");
  const made = fields(key["relying_party"], ["id", "origin"], "The passkey");
  const id = text(made["id"], "The passkey");
  if (id !== domain || made["origin"] !== `https://${domain}/`) {
    throw new Refusal("That passkey wasn't made on this page", [`It belongs to ${plain(id)}, which could then approve anything on your Servers.`],
      `Ask them to make one on ${domain}/#/setup instead.`);
  }
  return { ...key, account: text(key["account"], "The passkey") } as Passkey;
}

/**
 * `raw`, as Cloud handed it over to the page on `domain`, or a {@link Refusal}. A field this page doesn't know is refused,
 * never dropped, and one request never both deploys and trusts a key.
 */
export function parseRequest(raw: unknown, domain: string): ApprovalRequest {
  const request = fields(raw, ["v", "kind", "cluster", "servers", "members", "patch", "pins", "first_on", "key"], "The request");
  if (request["v"] !== 1) throw unreadable("It's in a form this page doesn't know.");
  const cluster = text(request["cluster"], "The Cluster");
  if (!isClusterKey(cluster)) throw unreadable("The Cluster is damaged.");
  const servers = list(request["servers"], "The list of Servers").map((entry) => {
    const server = fields(entry, ["id", "name", "identity"], "A Server");
    const identity = text(server["identity"], "A Server's address");
    if (!IDENTITY.test(identity)) throw unreadable("A Server's address is damaged.");
    return { name: text(server["name"], "A Server's name"), identity };
  });
  const members = list(request["members"], "The list of Servers' keys")
    .map((entry): KeyMember => {
      const member = fields(entry, ["id", "public_key"], "A Server's key");
      const key = list(member["public_key"], "A Server's key");
      if (key.length !== KEY_BYTES || !key.every(isByte)) throw unreadable("A Server's key is damaged.");
      return { id: text(member["id"], "A Server's key") as KeyMember["id"], public_key: [...key] };
    });
  const home = { cluster, servers, members };

  if (request["kind"] === "deploy") {
    if (request["key"] !== undefined) throw unreadable("It's a deploy that also asks to trust a key.");
    if (typeof request["patch"] !== "object" || request["patch"] === null) throw unreadable("The change is damaged.");
    return {
      ...home, kind: "deploy", patch: request["patch"] as Patch,
      pins: texts(request["pins"], "An image"), first_on: texts(request["first_on"], "A Volume's Server"),
    };
  }
  if (request["kind"] === "trust") {
    if (["patch", "pins", "first_on"].some((field) => request[field] !== undefined)) throw unreadable("It asks to trust a key and also deploys.");
    const key = fields(request["key"], ["device", "passkey", "label"], "The key");
    if ((key["device"] === undefined) === (key["passkey"] === undefined)) throw unreadable("The key is damaged.");
    const label = key["label"] === undefined ? null : text(key["label"], "The key's name");
    return {
      ...home, kind: "trust", label,
      key: key["device"] === undefined ? { person: passkey(key["passkey"], domain) } : { computer: text(key["device"], "The key") },
    };
  }
  throw unreadable("This page can approve a deploy, a computer or a person's passkey, and this is none of them.");
}
