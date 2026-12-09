export type StartProgress<A> = { approval: A | null; taken: boolean; expiresAt?: number };

export async function confirmThenRecord<A, T>(progress: StartProgress<A>, steps: {
  readonly sign: () => Promise<A>;
  readonly confirm: (approval: A) => Promise<void>;
  readonly record: (approval: A) => Promise<T>;
}) {
  if (!progress.taken && progress.expiresAt !== undefined && Date.now() >= progress.expiresAt) progress.approval = null;
  progress.approval ??= await steps.sign();
  if (!progress.taken) {
    await steps.confirm(progress.approval);
    progress.taken = true;
  }
  return steps.record(progress.approval);
}
