import { refused, type StoreRefusal } from "#/lib/refusal";

export const REQUEST_KEY_HEADER = "x-ployz-request-key";
const REQUEST_KEY = /^[A-Za-z0-9_-]{8,64}$/;

/** The request key a header carries, or a refusal when it isn't one. */
export function requestKeyOf(header: string | null): { ok: true; key: string | null } | { ok: false; refusal: StoreRefusal } {
  if (header === null) return { ok: true, key: null };
  return REQUEST_KEY.test(header)
    ? { ok: true, key: header }
    : refused("invalid_argument", "A request key is 8 to 64 letters, digits, '-' or '_'.");
}
