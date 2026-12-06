import type { Client, CredentialId, MachineId, MachineTarget, SealingPublicKey, Signed, WireGuardPublicKey } from "@ployz/sdk";

export type RecoveryDeclaration = {
  passkey: CredentialId;
  recipient: string;
  sealing_key: SealingPublicKey;
  issued_at: number;
  expires_at: number;
};

export type PasskeyRecover = {
  machine: MachineId;
  wireguard_key: WireGuardPublicKey;
  sealing_key: SealingPublicKey;
  issued_at: number;
  expires_at: number;
};

export type WrapSealingKeyForPasskeyRequest = { declaration: Signed };
export type WrapSealingKeyForPasskeyResponse = { copy: string };
export type RecoverSealingKeyWithPasskeyRequest = { statement: Signed; sealed: string };
export type SealingKeyRecovered = { public_key: SealingPublicKey };

type PasskeyRecoveryClient = {
  wrapSealingKeyForPasskey(machine: MachineTarget, request: WrapSealingKeyForPasskeyRequest): Promise<WrapSealingKeyForPasskeyResponse>;
  recoverSealingKeyWithPasskey(machine: MachineTarget, request: RecoverSealingKeyWithPasskeyRequest): Promise<SealingKeyRecovered>;
};

export const servesPasskeyRecovery = (client: Client): client is Client & PasskeyRecoveryClient =>
  "wrapSealingKeyForPasskey" in client && "recoverSealingKeyWithPasskey" in client;
