import type { HiddenHost, SignedLine, SignedService } from "@ployz/sdk";
import { TriangleAlertIcon } from "lucide-react";
import type { ReactNode } from "react";

/** The Service a line is about, by the name the Servers run it under, with its ID. */
function ServiceLabel({ service }: { service: SignedService }) {
  return (
    <span className="font-medium">
      {service.name}{" "}
      {service.state === "new"
        ? <span className="text-muted-foreground">(new)</span>
        : <span className="font-mono text-xs text-muted-foreground">{service.state === "gone" ? "not running · " : ""}{service.id}</span>}
    </span>
  );
}

/**
 * Every line a Deploy signs, as `ployz deploy` prints it: each field from its typed value, Sealed values only as secrets,
 * each URL's host as a URL parser reaches it, and each secret a change hands to another Service called out. Every
 * string arrives escaped, so none can move or hide text.
 */
export function SignedLines({ lines }: { lines: ReadonlyArray<SignedLine> }) {
  return (
    <ul className="flex flex-col gap-2 text-sm" aria-label="What your passkey signs">
      {lines.map((line, index) => (
        <li key={index} className="flex min-w-0 flex-col gap-0.5">
          <ServiceLabel service={line.service} />
          <Line line={line} />
        </li>
      ))}
    </ul>
  );
}

function Line({ line }: { line: SignedLine }) {
  switch (line.kind) {
    case "field":
      return (
        <>
          <span className="min-w-0 break-all">
            <span className="font-mono text-xs">{line.field}</span>{" "}
            {line.from === undefined
              ? <Value text={line.to} hosts={line.hosts} />
              : <><span className="text-muted-foreground"><Value text={line.from} hosts={line.from_hosts} /></span> → <Value text={line.to} hosts={line.hosts} /></>}
          </span>
          {line.hidden_host === undefined ? null : <Warning>{HIDDEN_HOST[line.hidden_host]}</Warning>}
        </>
      );
    case "removed":
      return <span className="text-destructive">Removed, with its copies on every Server.</span>;
    case "saved":
      return <span>Starts with saved secrets sealed under an identity none of your servers' services has: <Keys keys={line.keys} /></span>;
    case "reads":
      return <span>Reads {line.owner}'s secrets: <Keys keys={line.keys} /></span>;
    case "foreign":
      return <Warning>Opens secrets sealed for another environment{line.keys.length > 0 ? <>: <Keys keys={line.keys} /></> : "."}</Warning>;
    case "opens":
      return <Warning>Opens {line.owner}'s secrets: <Keys keys={line.keys} /></Warning>;
    case "shares":
      return <Warning>Holds shared secrets also held by {line.holder}: <Keys keys={line.keys} /></Warning>;
    case "unlisted":
      return (
        <Warning>
          {line.shared ? "Reads shared secrets that none of your servers' services hold: " : "Reads secrets that belong to a service your servers don't list: "}
          <Keys keys={line.keys} />
        </Warning>
      );
  }
}

const HIDDEN_HOST = {
  secret: "Its host may be inside a secret.",
  replaced: "Its host can no longer be read.",
} satisfies Record<HiddenHost, string>;

function Value({ text, hosts = [] }: { text: string; hosts?: ReadonlyArray<string> | undefined }) {
  return <span className="font-mono text-xs">{text}{hosts.length > 0 ? ` (host: ${hosts.join(", ")})` : null}</span>;
}

function Keys({ keys }: { keys: ReadonlyArray<string> }) {
  return <span className="font-mono text-xs">{keys.join(", ")}</span>;
}

function Warning({ children }: { children: ReactNode }) {
  return (
    <span className="flex items-start gap-1.5 text-warning">
      <TriangleAlertIcon className="mt-0.5 size-3.5 shrink-0" />
      <span>{children}</span>
    </span>
  );
}
