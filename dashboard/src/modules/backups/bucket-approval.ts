import type { BucketTerms, PasskeyBucketApproval } from "./backups";
import { approve } from "#/modules/passkeys/browser-session";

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

export async function approvedBucket(terms: BucketTerms, input: BucketInput, now = Date.now()): Promise<PasskeyBucketApproval> {
  const { bucketRecordBody, sealPlatform } = await import("@ployz/sdk/authority");
  const { endpoint, bucket } = place(input.url);
  const credentials = sealPlatform(terms.cluster, "backup-bucket", JSON.stringify({
    access_key_id: input.accessKeyId.trim(),
    secret_access_key: input.secretAccessKey.trim(),
  }));
  const { answer } = await approve({
    owner: null, cluster: terms.cluster, purpose: "workflow", signers: "passkey",
    answer: (signer, sign) => sign(bucketRecordBody({
      cluster: terms.cluster,
      generation: terms.generation,
      endpoint,
      bucket,
      region: input.region.trim() || "auto",
      credentials,
      issued_at: now,
      signer,
    })),
  });
  const assertion = answer.assertions?.[0];
  if (assertion === undefined) throw new BucketNotApproved("Your passkey didn't answer. Try again.");
  return { passkey: { body: answer.body, assertion } };
}
