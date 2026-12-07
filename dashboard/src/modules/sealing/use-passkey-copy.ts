import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";
import { readStored, writeStored } from "#/hooks/use-stored-state";
import { passkeyAnswer, PasskeyDeclined, statementChallenge, type OnlyPasskey } from "#/modules/passkeys/passkey-statement";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { heldSealingKey } from "#/modules/sealing/awaited-key";
import { recoverWithPasskeyFn, wrapPasskeyCopyFn } from "#/modules/sealing/recovery-copy.functions";
import { passkeyCopySetupQueryOptions, type Recovery } from "#/modules/sealing/recovery-copy.queries";

type CopySetup = { readonly organizationId: string; readonly sealingKey: string; readonly passkeys: readonly OnlyPasskey[] };

const asked = new Set<string>();
const noPrfKey = (credentialId: string) => `ployz.passkey-no-prf.${credentialId}`;
const declinedKey = (sealingKey: string, credentialId: string) => `ployz.passkey-copy-declined.${sealingKey}.${credentialId}`;

async function setUpPasskeyCopy(organizationSlug: string, setup: CopySetup) {
  const passkeys = setup.passkeys.filter(({ credentialId }) =>
    readStored(noPrfKey(credentialId)) === null && readStored(declinedKey(setup.sealingKey, credentialId)) === null
    && !asked.has(`${setup.sealingKey}\0${credentialId}`));
  if (passkeys.length === 0) return false;
  const ask = (credentialId: string) => asked.add(`${setup.sealingKey}\0${credentialId}`);
  let answered: OnlyPasskey | undefined;
  try {
    const { declarationBody, recoveryKeyPair, recoverySalt } = await import("#/modules/sealing/passkey-copy-crypto");
    const salt = await recoverySalt(setup.organizationId, setup.sealingKey);
    const { assertion, prf } = await passkeyAnswer(crypto.getRandomValues(new Uint8Array(32)), passkeys, salt);
    answered = passkeys.find(({ credentialId }) => credentialId === assertion.credential_id);
    if (answered === undefined) return false;
    ask(answered.credentialId);
    if (prf === null) {
      writeStored(noPrfKey(answered.credentialId), "1");
      return setUpPasskeyCopy(organizationSlug, setup);
    }
    const { recipient } = await recoveryKeyPair(prf);
    const body = declarationBody(answered.credentialId, recipient, setup.sealingKey);
    const signed = await passkeyAnswer(await statementChallenge(body, "recovery"), [answered]);
    await wrapPasskeyCopyFn({ data: { organizationSlug, body, assertion: signed } });
    return true;
  } catch {
    if (answered === undefined) for (const { credentialId } of passkeys) writeStored(declinedKey(setup.sealingKey, credentialId), "1");
    return false;
  }
}

export function usePasskeyCopySetup(organizationSlug: string, member: boolean) {
  const queryClient = useQueryClient();
  const sealingKey = heldSealingKey(useRuntimeLens(organizationSlug).machines.map((machine) => machine.sealing));
  const setup = useQuery({ ...passkeyCopySetupQueryOptions(organizationSlug, sealingKey ?? ""), enabled: member && sealingKey !== null }).data;
  useEffect(() => {
    if (setup == null) return;
    void setUpPasskeyCopy(organizationSlug, setup).then(async (made) => {
      if (!made) return;
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["sealing", organizationSlug, "passkey-copy-setup"] }),
        queryClient.invalidateQueries({ queryKey: ["passkeys", organizationSlug] }),
      ]);
    });
  }, [organizationSlug, setup, queryClient]);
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
