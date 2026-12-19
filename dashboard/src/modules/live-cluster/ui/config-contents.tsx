import type { Patch } from "@ployz/sdk";
import { configText } from "./config-files-section";

/** `text` with each character that would act rather than show as its `\u{…}` escape, line by line, as core escapes it. */
export const escapedLines = (text: string) =>
  text.split("\n").map((line) => line.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, (c) => `\\u{${c.codePointAt(0)?.toString(16)}}`)).join("\n");

/** Every config file the Patch sets, each whole, so a person can read all of what the summary line names by digest. */
export function ConfigContents({ patch }: { patch: Patch }) {
  const files = [
    ...Object.values(patch.services ?? {}).flatMap((change) => "edit" in change
      ? change.edit.edits.flatMap((edit) => "config" in edit && edit.config.to !== null ? [{ service: change.edit.name, name: edit.config.name, content: edit.config.to }] : [])
      : []),
    ...(patch.new ?? []).flatMap((spec) => spec.configs.map((config) => ({ service: spec.name, name: config.name, content: config.content }))),
  ];
  if (files.length === 0) return null;
  return (
    <div className="flex flex-col gap-1">
      <p className="text-sm font-medium">Config files</p>
      {files.map((file) => {
        const text = configText(file.content);
        return (
          <details key={`${file.service}/${file.name}`} className="text-sm">
            <summary className="cursor-pointer">{file.service} <span className="font-mono text-xs">{file.name}</span></summary>
            {text === null
              ? <p className="text-muted-foreground">Binary, {file.content.length} bytes.</p>
              : <pre className="max-h-64 overflow-auto rounded-md bg-muted p-2 font-mono text-xs whitespace-pre-wrap break-all">{escapedLines(text)}</pre>}
          </details>
        );
      })}
    </div>
  );
}
