import type { StagedFile } from "@ployz/sdk";

/**
 * Every config file a Deploy signs, each whole and escaped as `ployz deploy` prints it, so a person can read all of
 * what the summary line names by digest.
 */
export function ConfigContents({ files }: { files: ReadonlyArray<StagedFile> }) {
  if (files.length === 0) return null;
  return (
    <div className="flex flex-col gap-1">
      <p className="text-sm font-medium">Config files</p>
      {files.map((file) => (
        <details key={`${file.service}/${file.name}`} className="text-sm">
          <summary className="cursor-pointer">{file.service} <span className="font-mono text-xs">{file.name}</span></summary>
          <pre className="max-h-64 overflow-auto rounded-md bg-muted p-2 font-mono text-xs whitespace-pre-wrap break-all">{file.lines.join("\n")}</pre>
        </details>
      ))}
    </div>
  );
}
