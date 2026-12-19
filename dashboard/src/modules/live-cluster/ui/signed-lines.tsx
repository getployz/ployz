import type { SignedLine, SignedService } from "@ployz/sdk";
import { TriangleAlertIcon } from "lucide-react";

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
        <span className="min-w-0 break-all">
          <span className="font-mono text-xs">{line.field}</span>{" "}
          {line.from === undefined
            ? <span className="font-mono text-xs">{line.to}</span>
            : <><span className="font-mono text-xs text-muted-foreground">{line.from}</span> → <span className="font-mono text-xs">{line.to}</span></>}
        </span>
      );
    case "removed":
      return <span className="text-destructive">Removed, with its copies on every Server.</span>;
    case "foreign":
      return (
        <span className="flex items-start gap-1.5 text-warning">
          <TriangleAlertIcon className="mt-0.5 size-3.5 shrink-0" />
          <span>Opens secrets sealed for another environment.</span>
        </span>
      );
    case "opens":
      return (
        <span className="flex items-start gap-1.5 text-warning">
          <TriangleAlertIcon className="mt-0.5 size-3.5 shrink-0" />
          <span>Opens {line.owner}'s secrets: <span className="font-mono text-xs">{line.keys.join(", ")}</span></span>
        </span>
      );
    case "shares":
      return (
        <span className="flex items-start gap-1.5 text-warning">
          <TriangleAlertIcon className="mt-0.5 size-3.5 shrink-0" />
          <span>Holds shared secrets also held by {line.holder}: <span className="font-mono text-xs">{line.keys.join(", ")}</span></span>
        </span>
      );
  }
}
