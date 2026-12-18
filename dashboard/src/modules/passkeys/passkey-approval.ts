import type { Signed } from "@ployz/sdk";
import { type IdentityCard, type OnlyPasskey, passkeyAnswer, passkeyDeclined, passkeyPrompt, type Purpose, statementChallenge } from "./passkey-statement";

export type Ask<A> = {
  readonly purpose: Purpose;
  readonly passkeys?: readonly OnlyPasskey[];
  readonly card?: IdentityCard;
  readonly answer: (sign: (body: string) => Promise<Signed>) => A | Promise<A>;
};

/** `ask`'s answer, each body in it answered by the person's passkey with a prompt of its own. */
export async function approve<A>(ask: Ask<A>): Promise<A> {
  return ask.answer(async (body) => {
    try {
      const challenge = await statementChallenge(body, ask.purpose);
      const assertion = await (ask.card === "skipped" ? passkeyPrompt(challenge, ask.passkeys) : passkeyAnswer(challenge, ask.passkeys));
      return { body, signatures: [], assertions: [assertion] };
    } catch (error) {
      throw passkeyDeclined(error);
    }
  });
}
