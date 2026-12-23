/** A request this page won't sign: what's wrong, each reason, and what the person does next. */
export class Refusal extends Error {
  constructor(
    readonly title: string,
    readonly reasons: readonly string[],
    readonly next: string,
    /** Whether the next step is on this page's own setup screen. */
    readonly setup = false,
  ) {
    super(`${title}: ${reasons.join(" ")}`);
  }
}
