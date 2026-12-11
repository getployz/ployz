const typed = new Map<string, string>();

const keyOf = (environment: string, service: string, key: string) => JSON.stringify([environment, service, key]);

export type Awaiting = { readonly service: string; readonly key: string; readonly input: string };
type Asker = (environment: string, awaiting: readonly Awaiting[]) => Promise<boolean>;
let asker: Asker | null = null;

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
  /** One entry per template input, each with every variable it sets. */
  byInput(awaiting: readonly Awaiting[]) {
    const inputs = new Map<string, Awaiting[]>();
    for (const item of awaiting) inputs.set(item.input, [...inputs.get(item.input) ?? [], item]);
    return [...inputs.values()];
  },
  ask(environment: string, awaiting: readonly Awaiting[]) {
    return asker === null ? Promise.resolve(false) : asker(environment, awaiting);
  },
  answerWith(next: Asker) {
    asker = next;
    return () => {
      if (asker === next) asker = null;
    };
  },
};
