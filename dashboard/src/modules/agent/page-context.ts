import type { ModelMessage } from "@tanstack/ai";
import { Effect, Schema } from "effect";

const Value = Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(200));

/** Where in the dashboard the member is: the page they view and the Project, Environment, Service or record it names. */
export const PageContext = Schema.Struct({
  page: Value,
  project: Schema.optional(Value),
  environment: Schema.optional(Value),
  /** The Environment's id, which outlives renames of it and its Project. */
  environment_id: Schema.optional(Value),
  /** The Service's name, the way tools take it. */
  service: Schema.optional(Value),
  deployment: Schema.optional(Value),
  server: Schema.optional(Value),
});
export type PageContext = typeof PageContext.Type;

const TAG = "<dashboard-page ";
const ORDER = ["page", "project", "environment", "environment_id", "service", "deployment", "server"] as const satisfies ReadonlyArray<keyof PageContext>;

const escape = (value: string) =>
  value.replaceAll("&", "&amp;").replaceAll("\"", "&quot;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");

/** One line, the same bytes for the same place, so a block repeats exactly and the prompt prefix stays cacheable. */
export function renderPageContext(context: PageContext): string {
  const attributes = ORDER.flatMap((key) => {
    const value = context[key];
    return value === undefined ? [] : [`${key}="${escape(value)}"`];
  });
  return `${TAG}${attributes.join(" ")}/>`;
}

const isPageContext = (text: string) => text.startsWith(TAG);
const isString = Schema.is(Schema.String);
const isTextPart = Schema.is(Schema.Struct({ type: Schema.Literal("text"), content: Schema.String }));

/**
 * What the member typed: a message's text without the page block Cloud put before it, so a page named "deploy"
 * deploys nothing. Takes a model message's `content` or a chat message's `parts`.
 */
export function typedText(
  content: string | null | undefined | ReadonlyArray<{ readonly type: string }>,
  separator = "",
): string {
  if (isString(content)) return content;
  return (content ?? []).flatMap((part) => isTextPart(part) && !isPageContext(part.content) ? [part.content] : []).join(separator);
}

/** The block a member message opens with, if any. */
export function pageContextOf(message: ModelMessage): string | undefined {
  if (message.role !== "user" || !Array.isArray(message.content)) return undefined;
  const [first] = message.content;
  return first?.type === "text" && isPageContext(first.content) ? first.content : undefined;
}

/** The newest block in a stored thread: where the member last was. */
export function latestPageContext(messages: ReadonlyArray<ModelMessage>): string | undefined {
  for (let index = messages.length - 1; index >= 0; index--) {
    const message = messages[index];
    const block = message === undefined ? undefined : pageContextOf(message);
    if (block !== undefined) return block;
  }
  return undefined;
}

const unescape = (value: string) =>
  value.replaceAll("&quot;", "\"").replaceAll("&lt;", "<").replaceAll("&gt;", ">").replaceAll("&amp;", "&");

export function readPageContext(block: string): ReadonlyMap<string, string> {
  return new Map([...block.matchAll(/(\w+)="([^"]*)"/g)].map(([, key = "", value = ""]) => [key, unescape(value)]));
}

/** `message` opening with `block`, its own text after it. */
export function withPageContext(message: ModelMessage, block: string): ModelMessage {
  const own = Array.isArray(message.content)
    ? message.content.filter((part) => !(part.type === "text" && isPageContext(part.content)))
    : message.content ? [{ type: "text" as const, content: message.content }] : [];
  return { ...message, content: [{ type: "text", content: block }, ...own] };
}

export type Listing = { project: string; environments: ReadonlyArray<{ id: string; name: string }> };

/** Where the page puts the agent, by the names it shows. */
export type PagePlace =
  /** No page, or one outside any Environment: a tool takes the Organization's defaults. */
  | { readonly at: "organization" }
  /** The page's Environment, by the names the page shows. */
  | { readonly at: "here"; readonly project: string; readonly environment: string };

const ORGANIZATION: PagePlace = { at: "organization" };

/** Where `block` puts the agent. */
export function placeOfPage(block: string | undefined): PagePlace {
  const at = block === undefined ? new Map<string, string>() : readPageContext(block);
  const project = at.get("project");
  const environment = at.get("environment");
  return project === undefined || environment === undefined ? ORGANIZATION : { at: "here", project, environment };
}

/** The Project and Environment a tool call runs in, or why it may not run. */
export type CallPlace = { readonly project: string | null; readonly environment: string | null };

export function placeForCall(page: PagePlace): CallPlace {
  return page.at === "here" ? { project: page.project, environment: page.environment } : { project: null, environment: null };
}
