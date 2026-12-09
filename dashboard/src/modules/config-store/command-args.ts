import type { JsonValue } from "@ployz/sdk";
import { Option, Schema } from "effect";

const Command = Schema.Union([Schema.String, Schema.Array(Schema.String)]);
/** A command Setting's value: a line, or the arguments it runs without a shell. */
export type CommandValue = typeof Command.Type;

const decode = Schema.decodeUnknownOption(Command);
export const commandOf = (value: JsonValue | undefined): CommandValue | null => Option.getOrNull(decode(value));

/** Whether `command` is arguments, run without a shell, rather than a line. */
export const isArgs = (command: CommandValue): command is readonly string[] => !Schema.is(Schema.String)(command);

/** A command as the one line its field shows. */
export const commandText = (command: CommandValue | null) => command === null ? null : isArgs(command) ? joinArgs(command) : command;

const PLAIN = /^[^\s'"\\]+$/u;

/** Arguments as one line `splitArgs` reads back, quoted only where a word needs it. */
export function joinArgs(args: readonly string[]): string {
  return args.map((arg) => (PLAIN.test(arg) ? arg : `'${arg.replaceAll("'", `'\\''`)}'`)).join(" ");
}

/** A line split into arguments the way a shell would quote it, without running one. */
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

/** The first thing in `line` only a shell understands, outside quotes: `&&`, a pipe, `$VAR`. */
export function shellSyntax(line: string): string | null {
  const bare = line.replace(/'[^']*'/gu, "");
  return /&&|\|\||[|;<>`]|\$\(|\$\{?[A-Za-z_]\w*\}?/u.exec(bare)?.[0] ?? null;
}
