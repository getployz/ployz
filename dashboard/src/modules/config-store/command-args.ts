import type { JsonValue } from "@ployz/sdk";
import { Option, Schema } from "effect";

const Command = Schema.Union([Schema.String, Schema.Array(Schema.String)]);
export type CommandValue = typeof Command.Type;

const decode = Schema.decodeUnknownOption(Command);
export const commandOf = (value: JsonValue | undefined): CommandValue | null => Option.getOrNull(decode(value));

export const isArgs = (command: CommandValue): command is readonly string[] => !Schema.is(Schema.String)(command);

export const commandText = (command: CommandValue | null) => command === null ? null : isArgs(command) ? joinArgs(command) : command;

const PLAIN = /^[^\s'"\\]+$/u;

export function joinArgs(args: readonly string[]): string {
  return args.map((arg) => (PLAIN.test(arg) ? arg : `'${arg.replaceAll("'", `'\\''`)}'`)).join(" ");
}

export function splitArgs(line: string): string[] {
  const args: string[] = [];
  let word: string | null = null;
  let quote: "'" | '"' | null = null;
  for (let index = 0; index < line.length; index++) {
    const char = line[index] ?? "";
    if (quote) {
      if (char === quote) quote = null;
      else if (char === "\\" && quote === '"' && index + 1 < line.length) word = (word ?? "") + line[++index];
      else word = (word ?? "") + char;
    } else if (char === "'" || char === '"') {
      quote = char;
      word ??= "";
    } else if (char === "\\" && index + 1 < line.length) {
      word = (word ?? "") + line[++index];
    } else if (/\s/u.test(char)) {
      if (word !== null) args.push(word);
      word = null;
    } else {
      word = (word ?? "") + char;
    }
  }
  if (word !== null) args.push(word);
  return args;
}

export function firstShellOnlyToken(line: string): string | null {
  const bare = line.replace(/'[^']*'/gu, "");
  return /&&|\|\||[|;<>`]|\$\(|\$\{?[A-Za-z_]\w*\}?/u.exec(bare)?.[0] ?? null;
}
