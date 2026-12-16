import type { InputRules } from "@ployz/sdk";
import { inputRuleError } from "#/lib/input-rules";

const typed = new Map<string, string>();

const keyOf = (environment: string, service: string, key: string) => JSON.stringify([environment, service, key]);

export type Awaiting = { readonly service: string; readonly key: string; readonly input: string; readonly rules?: InputRules };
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
  broken(item: Awaiting, value: string) {
    return value === "" ? null : inputRuleError(item.key, item.rules ?? {}, value);
  },
  ready(awaiting: readonly Awaiting[], values: ReadonlyMap<string, string>) {
    return awaiting.every((item) => {
      const value = values.get(item.input) ?? "";
      return value !== "" && typedSecrets.broken(item, value) === null;
    });
  },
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
