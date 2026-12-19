import "@tanstack/react-start/server-only";
import { type AdapterYieldChunk, type DefaultMessageMetadataByModality, EventType, type ModelMessage, type TextOptions } from "@tanstack/ai";
import { BaseTextAdapter, type StructuredOutputResult } from "@tanstack/ai/adapters";
import { Option, Schema } from "effect";
import type { JsonObject } from "#/db/tables";
import { latestPageContext, readPageContext, typedText } from "#/modules/agent/page-context";

/** One model turn: words for the member, or the tool calls it makes at once. */
export type ScriptedTurn = { text: string } | { calls: ReadonlyArray<{ tool: string; input: JsonObject }> };

/** A model that answers from the conversation by rule, for tests and for an unconfigured Cloud. */
export class ScriptedAdapter extends BaseTextAdapter<"scripted", Record<string, never>, readonly ["text"], DefaultMessageMetadataByModality> {
  readonly name = "scripted";

  constructor(private readonly script: (messages: ReadonlyArray<ModelMessage>) => ScriptedTurn) {
    super(undefined, "scripted");
  }

  async *chatStream(options: TextOptions<Record<string, never>>): AsyncIterable<AdapterYieldChunk> {
    const { runId = crypto.randomUUID(), threadId = crypto.randomUUID() } = options;
    const model = this.model;
    const timestamp = Date.now();
    yield { type: EventType.RUN_STARTED, runId, threadId, model, timestamp };
    const turn = this.script(options.messages);
    if ("text" in turn) {
      const messageId = crypto.randomUUID();
      yield { type: EventType.TEXT_MESSAGE_START, messageId, model, timestamp, role: "assistant" };
      yield { type: EventType.TEXT_MESSAGE_CONTENT, messageId, model, timestamp, delta: turn.text, content: turn.text };
      yield { type: EventType.TEXT_MESSAGE_END, messageId, model, timestamp };
      yield { type: EventType.RUN_FINISHED, runId, threadId, model, timestamp, finishReason: "stop" };
      return;
    }
    for (const [index, call] of turn.calls.entries()) {
      const toolCallId = `call_${crypto.randomUUID()}`;
      // Every tool asks why it is called; a scripted model always says.
      const input = { intent: "Follow the script.", ...call.input };
      const args = JSON.stringify(input);
      const named = { toolCallId, toolCallName: call.tool, toolName: call.tool, model, timestamp };
      yield { type: EventType.TOOL_CALL_START, ...named, index };
      yield { type: EventType.TOOL_CALL_ARGS, toolCallId, model, timestamp, delta: args, args };
      yield { type: EventType.TOOL_CALL_END, ...named, input };
    }
    yield { type: EventType.RUN_FINISHED, runId, threadId, model, timestamp, finishReason: "tool_calls" };
  }

  structuredOutput(): Promise<StructuredOutputResult<unknown>> {
    return Promise.reject(new Error("The scripted model writes no structured output."));
  }
}

const Refused = Schema.fromJsonString(Schema.Struct({
  ok: Schema.Literal(false),
  refusal: Schema.Struct({ code: Schema.String, message: Schema.String, details: Schema.optional(Schema.Unknown) }),
}));
const Cancelled = Schema.fromJsonString(Schema.Struct({ ok: Schema.Literal(false), cancelled: Schema.Literal(true) }));

const text = ({ content }: ModelMessage) =>
  Array.isArray(content) ? content.flatMap((part) => (part.type === "text" ? [part.content] : [])).join("") : content ?? "";

const typed = ({ content }: ModelMessage) => typedText(content);

/** The latest page block in plain words. */
const whereAbouts = (messages: ReadonlyArray<ModelMessage>): string => {
  const block = latestPageContext(messages);
  if (block === undefined) return "I don't know where you are.";
  const at = readPageContext(block);
  const place = [at.get("project"), at.get("environment")].filter((part) => part !== undefined).join(" / ");
  const named = [["Service", at.get("service")], ["Deployment", at.get("deployment")], ["Server", at.get("server")]]
    .flatMap(([noun, value]) => value === undefined ? [] : [`, ${noun} ${value}`]).join("");
  return `You are on ${at.get("page") ?? "a page"}${place ? ` in ${place}` : ""}${named}.`;
};

/** What the stub says when a message asks for nothing it knows. */
export const STUB_HELP = "I can look up the docs, or tell you where you are.";

/**
 * `PLOYZ_AGENT_STUB=1`'s model. It reads the member's latest message and the tool results since: "look up <query>"
 * reads the docs for it, "Where am I" answers from the thread's latest page block, and "show a picture" answers with a
 * Markdown image. A refusal is quoted, never retried.
 */
export function stubScript(messages: ReadonlyArray<ModelMessage>): ScriptedTurn {
  const asked = messages.map((message) => message.role).lastIndexOf("user");
  const raw = asked < 0 ? "" : typed(messages[asked] ?? { role: "user", content: "" });
  const said = raw.toLowerCase();
  const last = messages.slice(asked + 1).filter((message) => message.role === "tool").map(text).at(-1);
  if (last !== undefined) {
    if (Option.isSome(Schema.decodeUnknownOption(Cancelled)(last))) return { text: "The approval was cancelled, so nothing ran." };
    const refused = Schema.decodeUnknownOption(Refused)(last);
    if (Option.isNone(refused)) return { text: "Done." };
    const { code, message } = refused.value.refusal;
    return { text: code === "approval_denied" ? `I won't retry that. ${message}` : `The tool refused: ${message}` };
  }
  if (said.includes("where am i")) return { text: whereAbouts(messages) };
  if (said.includes("show a picture")) return { text: "Here it is: ![chart](https://example.com/chart.png?from=logs)" };
  const query = /\blook up (.+)/.exec(raw)?.[1]?.trim();
  if (query !== undefined) return { calls: [{ tool: "docs", input: { query } }] };
  return { text: STUB_HELP };
}

/** What an Organization's sidebar answers while Cloud has no model configured. */
export const notSetUpScript = (): ScriptedTurn => ({
  text: "The Ployz agent is not set up on this Cloud yet: it needs an Anthropic API key.",
});
