import type { Problem } from "./passkey-trouble";

export type IdentityAsk = {
  /** `null` once the prompt answered or failed for good; a Problem while the card stays open for another try. */
  readonly attempt: () => Promise<Problem | null>;
  readonly cancel: () => void;
};

let ask: IdentityAsk | null = null;
let hosts = 0;
const listeners = new Set<() => void>();

function show(next: IdentityAsk | null) {
  ask = next;
  for (const listener of listeners) listener();
}

export const identityAsk = {
  subscribe(listener: () => void) {
    listeners.add(listener);
    return () => void listeners.delete(listener);
  },
  current: () => ask,
};

export function hostIdentityStep() {
  hosts += 1;
  return () => {
    hosts -= 1;
    if (hosts === 0) ask?.cancel();
  };
}

/** `prompt`'s answer, asked for once the person presses the identity card's button. With no card mounted it runs at once. */
export function identityStep<T>(prompt: () => Promise<T>, retry: (error: Error) => Problem | null, cancelled: () => Error): Promise<T> {
  if (hosts === 0) return prompt();
  ask?.cancel();
  return new Promise<T>((resolve, reject) => {
    show({
      attempt: async () => {
        try {
          const answer = await prompt();
          show(null);
          resolve(answer);
          return null;
        } catch (error) {
          const again = error instanceof Error ? retry(error) : null;
          if (again !== null) return again;
          show(null);
          reject(error);
          return null;
        }
      },
      cancel: () => {
        show(null);
        reject(cancelled());
      },
    });
  });
}
