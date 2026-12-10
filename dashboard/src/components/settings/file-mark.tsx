import type { ReactNode } from "react";
import { FileCodeIcon } from "lucide-react";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

export function withFileMark(label: ReactNode, mark: string | undefined) {
  if (mark === undefined) return label;
  return (
    <span className="inline-flex items-center gap-1.5">
      {label}
      <Tooltip>
        <TooltipTrigger render={<span role="img" aria-label={mark} className="inline-flex text-muted-foreground" />}>
          <FileCodeIcon className="size-3.5" />
        </TooltipTrigger>
        <TooltipContent>{mark}</TooltipContent>
      </Tooltip>
    </span>
  );
}
