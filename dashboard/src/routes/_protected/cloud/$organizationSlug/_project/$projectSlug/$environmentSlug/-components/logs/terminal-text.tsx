import { useMemo } from "react";
import Anser from "anser";
import { cn } from "#/lib/utils";

const ansiTones = new Map(Object.entries({
  "ansi-red": "text-destructive", "ansi-bright-red": "text-destructive",
  "ansi-green": "text-success", "ansi-bright-green": "text-success",
  "ansi-yellow": "text-warning", "ansi-bright-yellow": "text-warning",
  "ansi-blue": "text-info", "ansi-bright-blue": "text-info",
  "ansi-magenta": "text-chart-6", "ansi-bright-magenta": "text-chart-6",
  "ansi-cyan": "text-chart-2", "ansi-bright-cyan": "text-chart-2",
  "ansi-black": "text-muted-foreground", "ansi-bright-black": "text-muted-foreground",
}));
const ansiDecorations = {
  bold: "font-semibold", dim: "text-muted-foreground", italic: "italic", underline: "underline", strikethrough: "line-through",
  blink: null, reverse: null, hidden: "invisible",
} satisfies Record<Anser.DecorationName, string | null>;
const escapeCodes = new RegExp(String.raw`\x1b\[[0-9;?]*[A-Za-z]`, "g");
const toColumnOne = new RegExp(String.raw`\x1b\[1?G`, "g");

function lastStates(text: string) {
  return text.split("\n").map((line) => line.replace(toColumnOne, "\r").split("\r").filter((state) => state.replace(escapeCodes, "")).at(-1) ?? "").join("\n");
}

export function TerminalText({ text }: { text: string }) {
  const parts = useMemo(() => Anser.ansiToJson(lastStates(text), { use_classes: true, remove_empty: true }), [text]);
  return parts.map((part, index) => (
    <span key={index} className={cn(ansiTones.get(part.fg), part.decorations.map((decoration) => ansiDecorations[decoration]))}>{part.content}</span>
  ));
}
