import "@tanstack/react-start/server-only";
import { Effect, Schema, SchemaIssue } from "effect";
import type { JsonObject } from "#/db/tables";
import type { AgentCaller } from "#/modules/identity/actor";
import { NO_VISITOR_KEY, VISITOR_REFUSED } from "#/modules/agent/call-cloud.server";
import { Conflict, Forbidden, NotFound, Unavailable, Validation } from "#/server/public-error";

/** What a Remote MCP tool of Cloud's own answers, in the shape every tool's result takes. */
export type Outcome = { readonly ok: true; readonly value: JsonObject } | { readonly ok: false; readonly refusal: { readonly code: string; readonly message: string; readonly details?: JsonObject } };

export const refuse = (code: string, message: string, details?: JsonObject): Outcome =>
  ({ ok: false, refusal: details === undefined ? { code, message } : { code, message, details } });

export const NAMESPACE = { type: "string", description: "The Environment, by its Namespace as ployz names it, such as shop--production." } as const;

/** What a Remote MCP read says when the visitor key can't read the Servers. */
export const VISITOR_REFUSALS = {
  no_key: NO_VISITOR_KEY,
  no_servers: "This Organization has no servers yet.",
  untrusted: VISITOR_REFUSED,
} as const;

/** A tool Remote MCP serves itself, beside the shared catalog's. */
export type RemoteTool<R> = {
  readonly name: string;
  readonly title: string;
  readonly description: string;
  readonly inputSchema: JsonObject;
  readonly readOnly: boolean;
  /** Whether it can take something down; no when left out. */
  readonly destructive?: boolean;
  /** Whether doing it twice is the same as once; as `readOnly` says when left out. */
  readonly idempotent?: boolean;
  readonly run: (caller: AgentCaller, input: JsonObject, appUrl: URL) => Effect.Effect<Outcome, never, R>;
};

/** `tool`, its services inferred from its `run`. */
export const remoteTool = <R>(tool: RemoteTool<R>) => tool;

const issues = SchemaIssue.makeFormatterStandardSchemaV1();

/** `input` as `schema` reads it, or a Validation naming the first field that doesn't fit. */
export const decodeInput = <S extends Schema.Decoder<unknown>>(schema: S, input: JsonObject) =>
  Schema.decodeUnknownEffect(schema)(input, { onExcessProperty: "error" }).pipe(
    Effect.mapError((error) => {
      const [first] = issues(error.issue).issues;
      const at = (first?.path ?? []).map(String).join(".");
      return new Validation({ message: `${at === "" ? "" : `${at}: `}${first?.message ?? "This input doesn't fit"}. Nothing changed.`, userFacing: true });
    }),
  );

const refusalFor = (error: unknown): Outcome => {
  if (error instanceof Validation) return refuse("invalid_argument", error.message);
  if (error instanceof Forbidden) return refuse("forbidden", error.message);
  if (error instanceof NotFound && error.userFacing === true) return refuse("not_found", error.message);
  if (error instanceof Conflict && error.userFacing === true) return refuse("conflict", error.message);
  if (error instanceof Unavailable && error.userFacing === true) return refuse("unavailable", error.message);
  return refuse("unavailable", "Cloud couldn't answer this. Try again.");
};

/** A tool's answer when it fails: a refusal's own words, or nothing of an internal failure. */
export const settle = <E, R>(effect: Effect.Effect<Outcome, E, R>) => effect.pipe(Effect.catch((error) => Effect.succeed(refusalFor(error))));
