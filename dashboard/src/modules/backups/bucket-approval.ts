import type { BucketTerms, PasskeyBucketApproval } from "./backups";
import { passkeyAnswer, passkeyDeclined, statementChallenge } from "#/modules/passkeys/passkey-statement";

export type BucketInput = {
  readonly url: string;
  readonly region: string;
  readonly accessKeyId: string;
  readonly secretAccessKey: string;
};

export class BucketNotApproved extends Error {}

const place = (url: string) => {
  let parsed: URL;
  try {
    parsed = new URL(url.trim());
  } catch {
    throw new BucketNotApproved("Enter the bucket as https://<endpoint>/<bucket>.");
  }
  const parts = parsed.pathname.split("/").filter((part) => part.length > 0);
  if (parsed.protocol !== "https:") throw new BucketNotApproved("The bucket's URL must start with https://.");
  if (parts.length !== 1 || parts[0] === undefined) throw new BucketNotApproved("Enter the bucket as https://<endpoint>/<bucket>.");
  return { endpoint: `${parsed.origin}/`, bucket: parts[0] };
};

/** The bucket record for `input`, its credentials sealed to the Cluster here, with the person's passkey approval. */
export async function approvedBucket(terms: BucketTerms, input: BucketInput, now = Date.now()): Promise<PasskeyBucketApproval> {
  const { bucketRecordBody, sealPlatform } = await import("@ployz/sdk/authority");
  const { endpoint, bucket } = place(input.url);
  const credentials = sealPlatform(terms.cluster, "backup-bucket", JSON.stringify({
    access_key_id: input.accessKeyId.trim(),
    secret_access_key: input.secretAccessKey.trim(),
  }));
  const body = bucketRecordBody({
    cluster: terms.cluster,
    generation: terms.generation,
    endpoint,
    bucket,
    region: input.region.trim() || "auto",
    credentials,
    issued_at: now,
    signer: "passkey",
  });
  try {
    return { passkey: { body, assertion: await passkeyAnswer(await statementChallenge(body, "workflow")) } };
  } catch (error) {
    throw passkeyDeclined(error);
  }
}
