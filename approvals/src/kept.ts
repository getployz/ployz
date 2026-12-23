/**
 * What this browser keeps between visits: each Cluster's key, which the person read from their own Server, and this
 * page's key to read that Cluster's Servers. The first is what every answer is checked against, so nothing that came
 * from Cloud is ever written here.
 */
import { fromBase64 } from "./bytes.ts";

export type Cluster = { readonly key: string; readonly name: string };
export type Reader = { readonly secret: string; readonly until: number };

const CLUSTERS = "clusters";
const READERS = "readers";
const CODES = "codes";

function read<Value>(name: string): Readonly<Record<string, Value>> {
  try {
    return JSON.parse(localStorage.getItem(name) ?? "{}") as Record<string, Value>;
  } catch {
    return {};
  }
}

const write = (name: string, value: Readonly<Record<string, unknown>>) => localStorage.setItem(name, JSON.stringify(value));

export const clusters = (): Cluster[] => Object.entries(read<string>(CLUSTERS)).map(([key, name]) => ({ key, name }));
export const cluster = (key: string) => clusters().find((known) => known.key === key) ?? null;
export const keepCluster = ({ key, name }: Cluster) => write(CLUSTERS, { ...read(CLUSTERS), [key]: name });

/** The code of each passkey made in this browser, by the email it was made for, to read out when someone approves it. */
export const codes = () => Object.entries(read<string>(CODES));
export const keepCode = (account: string, code: string) => write(CODES, { ...read(CODES), [account]: code });

/** This page's key to read `of`'s Servers, while it still has a minute to live. */
export function reader(of: string): Uint8Array<ArrayBuffer> | null {
  const held = read<Reader>(READERS)[of];
  return held !== undefined && held.until > Date.now() + 60_000 ? fromBase64(held.secret) : null;
}
export const keepReader = (of: string, held: Reader) => write(READERS, { ...read(READERS), [of]: held });
export const dropReader = (of: string) => write(READERS, Object.fromEntries(Object.entries(read(READERS)).filter(([key]) => key !== of)));
