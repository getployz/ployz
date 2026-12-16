export type MadeSecret = { value: string; public?: string };

/**
 * A value `generator` asks for, made in this browser so Cloud never sees it: `${{ secret(32, "a-zA-Z") }}` gives 32
 * characters drawn uniformly from its charset, as ployz-core's `Generator` reads it. `${{ keypair(…) }}` gives a private
 * key, and `public` its public half for the plain variable the keypair names. `${{ uuid() }}` gives a version 4 UUID.
 */
export async function madeSecret(generator: string): Promise<MadeSecret> {
  const { makeKeypair, parseGenerator } = await import("@ployz/sdk/config");
  const parsed = parseGenerator(generator);
  if ("uuid" in parsed) return { value: crypto.randomUUID() };
  if ("public" in parsed) {
    const made = makeKeypair(generator, crypto.getRandomValues(new Uint8Array(32)));
    return { value: made.secret, public: made.public };
  }
  const { length, alphabet } = parsed;
  // Bytes at or past the largest multiple of the alphabet's size are dropped, so every character is equally likely.
  const limit = 256 - (256 % alphabet.length);
  let value = "";
  while (value.length < length) {
    for (const byte of crypto.getRandomValues(new Uint8Array(64))) {
      if (byte < limit && value.length < length) value += alphabet[byte % alphabet.length];
    }
  }
  return { value };
}

/** A sealed `secret` write, with the public half beside it when `made` is a keypair. */
export function besidePublic<Fields extends object>(fields: Fields, made: MadeSecret): Fields | (Fields & { public: string }) {
  return made.public === undefined ? fields : { ...fields, public: made.public };
}
