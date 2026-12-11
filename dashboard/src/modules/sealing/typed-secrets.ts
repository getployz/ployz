const typed = new Map<string, string>();

const keyOf = (environment: string, service: string, key: string) => JSON.stringify([environment, service, key]);

export type Awaiting = { readonly service: string; readonly key: string };
type Asker = (environment: string, awaiting: readonly Awaiting[]) => Promise<boolean>;
let asker: Asker | null = null;

/**
 * Secrets a person types for a Deploy before they can be sealed, held only in this tab's memory until Deploy seals them.
 * Never in router or history state, the query cache or any storage: a reload forgets them, and Deploy asks again.
 */
export const typedSecrets = {
  keep(environment: string, service: string, key: string, value: string) {
    typed.set(keyOf(environment, service, key), value);
  },
  get(environment: string, service: string, key: string) {
    return typed.get(keyOf(environment, service, key));
  },
  forget(environment: string, service: string, key: string) {
    typed.delete(keyOf(environment, service, key));
  },
  /** Asks the person for each of `awaiting` and keeps what they type: false when they close it, or nothing can ask. */
  ask(environment: string, awaiting: readonly Awaiting[]) {
    return asker === null ? Promise.resolve(false) : asker(environment, awaiting);
  },
  /** Makes `ask` open this tab's one dialog, until the returned function runs. */
  answerWith(next: Asker) {
    asker = next;
    return () => {
      if (asker === next) asker = null;
    };
  },
};
