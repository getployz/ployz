import { InfoHint } from "#/components/info-hint";

/** A setting's label with its one-sentence explanation behind an ⓘ, in place of a hint line. */
export function HintLabel({ label, hint }: { label: string; hint: string }) {
  return (
    <>
      {label} <span className="inline-flex align-middle"><InfoHint label={`About ${label.toLowerCase()}`}>{hint}</InfoHint></span>
    </>
  );
}
