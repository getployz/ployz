export type KeptAnswer<T> = {
  readonly of: (what: string, sign: () => Promise<T>) => Promise<T>;
  readonly drop: () => void;
};

export function keptAnswer<T>(): KeptAnswer<T> {
  let kept: { readonly what: string; readonly answer: T } | null = null;
  return {
    async of(what, sign) {
      if (kept?.what !== what) kept = { what, answer: await sign() };
      return kept.answer;
    },
    drop() {
      kept = null;
    },
  };
}
