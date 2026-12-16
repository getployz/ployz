import type { JsonValue } from "@ployz/sdk";
import { Option, Schema } from "effect";
import { isArgs, joinArgs, splitArgs } from "./command-args";

export type HealthcheckKind = "path" | "command";

export type Healthcheck = { kind: HealthcheckKind; text: string; timeoutSeconds: number; direct?: boolean; port?: number };

const decode = Schema.decodeUnknownOption(Schema.Union([
  Schema.Struct({ path: Schema.String, port: Schema.optional(Schema.Number), timeoutSeconds: Schema.Number }),
  Schema.Struct({ command: Schema.Union([Schema.String, Schema.Array(Schema.String)]), timeoutSeconds: Schema.Number }),
]));

/** The check `value` sets, or null when it is off or isn't one. */
export function healthcheckOf(value: JsonValue | undefined): Healthcheck | null {
  return Option.match(decode(value), {
    onNone: () => null,
    onSome: (shown) => "path" in shown
      ? { kind: "path", text: shown.path, timeoutSeconds: shown.timeoutSeconds, ...(shown.port === undefined ? {} : { port: shown.port }) }
      : isArgs(shown.command)
        ? { kind: "command", text: joinArgs(shown.command), timeoutSeconds: shown.timeoutSeconds, direct: true }
        : { kind: "command", text: shown.command, timeoutSeconds: shown.timeoutSeconds },
  });
}

export const healthcheckValue = ({ kind, text, timeoutSeconds, direct, port }: Healthcheck): JsonValue =>
  kind === "path"
    ? { path: text, ...(port === undefined ? {} : { port }), timeoutSeconds }
    : { command: direct ? splitArgs(text) : text, timeoutSeconds };
