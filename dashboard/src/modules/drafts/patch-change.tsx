import { LockIcon } from "lucide-react";
import type { Change, Piece } from "#/modules/drafts/patch-summary";

function Shown({ piece }: { piece: Piece }) {
  switch (piece.kind) {
    case "text": return <span className="font-mono whitespace-pre-wrap wrap-anywhere">{piece.text}</span>;
    case "said": return <span>{piece.text}</span>;
    case "secret": return <span className="whitespace-nowrap"><LockIcon aria-hidden className="inline size-3" /> a secret</span>;
    case "lines": return (
      <span className="my-1 block border-l indent-0">
        {piece.lines.map((line, index) => (
          // eslint-disable-next-line react/no-array-index-key
          <span key={index} className="flex gap-3">
            <span aria-hidden className="w-6 shrink-0 text-right tabular-nums select-none">{index + 1}</span>
            <span className="min-w-0 font-mono whitespace-pre-wrap wrap-anywhere">{line}</span>
          </span>
        ))}
      </span>
    );
  }
}

// eslint-disable-next-line react/no-array-index-key
export const pieces = (shown: Change["from"]) => shown.map((piece, index) => <Shown key={index} piece={piece} />);

/** One change of a Patch, on a line only it can draw: what wraps is indented under it. */
export function PatchChange({ change: { field, from, to } }: { change: Change }) {
  return <span className="block pl-4 -indent-4">{field}: {pieces(from)} to {pieces(to)}</span>;
}
