import { ChevronDownIcon } from "lucide-react";
import { RowWarning } from "#/components/settings/row-warning";
import { Button } from "#/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { InputGroupButton } from "#/components/ui/input-group";
import { shellSyntax } from "#/modules/config-store/command-args";

/** What runs in front of a command: shown before it while on, and the two ways it can run. */
export type CommandMode = {
  /** The words in front of the command while `on`, such as `sh -c`. */
  prefix: string;
  on: boolean;
  label: string;
  options: readonly [{ name: string; hint: string }, { name: string; hint: string }];
  onChange: (on: boolean) => void;
};

export const SHELL_MODE = {
  prefix: "sh -c",
  label: "How the command runs",
  options: [
    { name: "Shell", hint: "$VARS, && and pipes work." },
    { name: "Direct", hint: "Works without a shell." },
  ],
} as const;

export const ENTRYPOINT_MODE = {
  prefix: "ENTRYPOINT",
  label: "Image entrypoint",
  options: [
    { name: "Image entrypoint", hint: "Passed to the image's entrypoint." },
    { name: "Replace entrypoint", hint: "Runs instead of the image's entrypoint." },
  ],
} as const;

/** The prefix in front of a command field, which opens the choice of how it runs. */
export function CommandPrefix({ field, mode, changed }: { field: string; mode: CommandMode; changed?: boolean }) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger render={<InputGroupButton aria-label={`${field}: ${mode.label}`} data-changed={changed ? true : undefined} className="-ml-1 gap-0.5 text-muted-foreground" />}>
        {mode.on ? <span className="font-mono text-xs">{mode.prefix}</span> : null}
        <ChevronDownIcon />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-auto min-w-64">
        <DropdownMenuRadioGroup value={mode.on ? "on" : "off"} onValueChange={(next) => mode.onChange(next === "on")}>
          {(["on", "off"] as const).map((value, index) => (
            <DropdownMenuRadioItem key={value} value={value}>
              <span className="flex flex-col">
                <span>{mode.options[index]?.name}</span>
                <span className="text-xs text-muted-foreground">{mode.options[index]?.hint}</span>
              </span>
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** Running directly drops what follows `&&` and passes `$VAR` as text, so a line that needs a shell warns. */
export function NeedsShell({ text, direct, onShell }: { text: string; direct: boolean; onShell: () => void }) {
  const syntax = direct ? shellSyntax(text) : null;
  if (!syntax) return null;
  return (
    <RowWarning action={<Button type="button" variant="outline" size="xs" onClick={onShell}>Run in a shell</Button>}>
      <code className="font-mono">{syntax}</code> needs a shell.
    </RowWarning>
  );
}
