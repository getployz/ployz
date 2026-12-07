export type StartProgress = { approval: string | null; taken: boolean; expiresAt?: number };

export async function confirmThenRecord<T>(progress: StartProgress, steps: {
  readonly sign: () => Promise<string>;
  readonly confirm: (approval: string) => Promise<void>;
  readonly record: (approval: string) => Promise<T>;
}) {
  if (!progress.taken && progress.expiresAt !== undefined && Date.now() >= progress.expiresAt) progress.approval = null;
  progress.approval ??= await steps.sign();
  if (!progress.taken) {
    await steps.confirm(progress.approval);
    progress.taken = true;
  }
  return steps.record(progress.approval);
}
