import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import { passkeyAnswer, PasskeyDeclined, statementChallenge, type OnlyPasskey } from "#/modules/passkeys/passkey-statement";
import { recoverWithPasskeyFn, wrapPasskeyCopyFn } from "#/modules/sealing/recovery-copy.functions";
import type { CopySetup, Recovery } from "#/modules/sealing/recovery-copy.queries";

export const NO_PRF = "This passkey can't hold a copy of your Sealing Key. Add a passkey from Apple, Google or 1Password, or print a recovery code with ployz recovery rotate.";

export async function addPasskeyCopy(organizationSlug: string, setup: CopySetup, passkey: OnlyPasskey) {
  const { declarationBody, recoveryKeyPair, recoverySalt } = await import("#/modules/sealing/passkey-copy-crypto");
  const salt = await recoverySalt(setup.organizationId, setup.sealingKey);
  const { prf } = await passkeyAnswer(crypto.getRandomValues(new Uint8Array(32)), [passkey], salt);
  if (prf === null) throw new PasskeyDeclined({ message: NO_PRF });
  const { recipient } = await recoveryKeyPair(prf);
  const body = declarationBody(passkey.credentialId, recipient, setup.sealingKey);
  const signed = await passkeyAnswer(await statementChallenge(body, "recovery"), [passkey]);
  await wrapPasskeyCopyFn({ data: { organizationSlug, body, assertion: signed } });
}

/** Keep a copy of the Sealing Key on one of your passkeys: one prompt to unlock it, one to sign where it goes. */
export function useKeepPasskeyCopy(organizationSlug: string) {
  const queryClient = useQueryClient();
  const [pending, setPending] = useState(false);
  async function keep(setup: CopySetup, passkey: OnlyPasskey) {
    setPending(true);
    try {
      await addPasskeyCopy(organizationSlug, setup, passkey);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["sealing", organizationSlug] }),
        queryClient.invalidateQueries({ queryKey: ["passkeys", organizationSlug] }),
      ]);
    } catch (error) {
      if (!(error instanceof PasskeyDeclined && error.problem.cancelled === true)) {
        toast.error(error instanceof PasskeyDeclined ? error.message : toErrorMessage(error, "Couldn't keep a copy. Try again."));
      }
    } finally {
      setPending(false);
    }
  }
  return { keep, pending };
}

export async function recoverWithPasskeyCopy(organizationSlug: string, recovery: Recovery) {
  const { openCopy, recoverBody, recoveryKeyPair, recoverySalt, sealToServer } = await import("#/modules/sealing/passkey-copy-crypto");
  const body = recoverBody(recovery.machine, recovery.wireguardKey, recovery.sealingKey);
  const salt = await recoverySalt(recovery.organizationId, recovery.sealingKey);
  const { assertion, prf } = await passkeyAnswer(await statementChallenge(body, "recovery"), recovery.copies, salt);
  const copy = recovery.copies.find(({ credentialId }) => credentialId === assertion.credential_id);
  if (copy === undefined || prf === null) throw new PasskeyDeclined({ message: "This passkey can't recover your key." });
  const key = await openCopy(copy.copy, (await recoveryKeyPair(prf)).keyPair, recovery.sealingKey);
  const sealed = await sealToServer(key, recovery.wireguardKey, recovery.sealingKey);
  key.fill(0);
  return recoverWithPasskeyFn({ data: { organizationSlug, body, assertion, sealed } });
}
