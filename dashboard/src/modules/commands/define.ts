import "@tanstack/react-start/server-only";
import type { JsonValue } from "@ployz/sdk";
import { Effect, Schedule, Schema, SchemaIssue } from "effect";
import type { JsonObject } from "#/db/tables";
import { asRecord, asString } from "#/lib/json";
import { type OperationAsked, operationTitle } from "#/modules/operations/asked";
import { gateOperation, operationDigest } from "#/modules/operations/gate.server";
import { proposeCall } from "#/modules/proposals/proposal-link.server";
import { type CommandRefusal } from "#/modules/config-store/store.contract";
import { refused, type StoreRefusal, StoreRefused } from "#/lib/refusal";
import { type Caller, personSignedIn } from "#/modules/identity/actor";
import { decide, denied, kindOf, PERSON_ONLY_REFUSAL } from "#/modules/policy/decide";
import type { Permission } from "#/modules/organization/permissions";
import { NotFound } from "#/server/public-error";
import type { Database } from "#/server/database.server";

export const WITHIN_CLI_REQUEST = Schedule.spaced("1 second").pipe(Schedule.upTo({ duration: "9 seconds" }));

/** A command's answer: its output and an optional line for a human, or the refusal `ployz` prints. */
export type Ran<T> = { ok: true; output: T; message?: string } | { ok: false; refusal: StoreRefusal };

/** What a call to a command answers: its output, or its refusal in the shape Store tools refuse. */
export type Called<T> = { ok: true; output: T; message?: string } | { ok: false; refusal: CommandRefusal };

/**
 * How one call arrived. `key` is the `x-ployz-request-key` the CLI sends; no attempt is recorded under it, because every
 * published write converges on its own when retried.
 */
export type CommandCall = { readonly approved: string | null; readonly key: string | null };

/** Input fields decode with no services: a published command parses its input before it touches anything. */
type Fields = { readonly [x: PropertyKey]: Schema.Struct.Fields[PropertyKey] & { readonly DecodingServices: never } };
type InputOf<F extends Fields> = Schema.Struct<F>["Type"];
/** Failures every command answers as a refusal instead of an error. */
type Refusable = NotFound | StoreRefused;
type Effectful<A, E, R> = Effect.Effect<A, E | Refusable, R>;

type Gate<F extends Fields, E, R> =
  | "never"
  | {
    readonly gate: "ask";
    readonly asked: (caller: Caller, input: InputOf<F>) => Effectful<OperationAsked, E, R>;
    readonly agentsPropose?: true;
  };

type Kind<F extends Fields, E, R> =
  | { readonly kind: "read"; readonly gate?: never; readonly removes?: never; readonly idempotent?: never }
  /**
   * `removes`: it removes or revokes something, so agent hosts mark it destructive. `idempotent`: the same call made
   * again, with the same input, changes nothing more; a read always is. `reads`: this input only reads, so the call
   * runs as a read would: no gate, and nothing written when it refuses.
   */
  | {
    readonly kind: "write";
    readonly gate: Gate<F, E, R>;
    readonly removes: boolean;
    readonly idempotent: boolean;
    readonly reads?: (input: InputOf<F>) => boolean;
  };

type Shown = {
  readonly path: readonly string[];
  readonly about: string;
  /** A short label hosts show people: sentence case, verb first, at most 40 characters, no period. */
  readonly title: string;
  readonly examples: readonly string[];
  readonly requires: Permission;
  readonly agents: boolean;
  /** Its `run` reaches past Ployz, such as an address on the internet. */
  readonly openWorld: boolean;
  readonly render: "table" | "record" | "message";
};

export type CommandDef<N extends string, F extends Fields, O extends Schema.Top, E, R> = Kind<F, E, R> & Shown & {
  readonly name: N;
  readonly personOnly?: true;
  readonly positional: ReadonlyArray<keyof F & string>;
  readonly input: Schema.Struct<F>;
  readonly output: O;
  readonly run: (caller: Caller, input: InputOf<F>) => Effectful<Ran<O["Type"]>, E, R>;
};

/** A registered command: what the manifest shows of it, and how a call runs. */
export type Command<N extends string = string, O extends Schema.Top = Schema.Top, E = never, R = never> = Shown & {
  readonly name: N;
  readonly kind: "read" | "write";
  readonly gate: "never" | "ask";
  readonly approverMustHold: Permission | null;
  readonly removes: boolean;
  readonly idempotent: boolean;
  readonly positional: readonly string[];
  readonly input: Schema.Struct<Fields>;
  readonly output: O;
  readonly invoke: (caller: Caller, raw: JsonValue, call: CommandCall) => Effect.Effect<Called<O["Type"]>, Exclude<E, Refusable>, R | Database>;
};

const issues = SchemaIssue.makeFormatterStandardSchemaV1();

type Problem = { readonly message: string; readonly path?: ReadonlyArray<PropertyKey | { readonly key: PropertyKey }> | undefined };

/**
 * `invalid_argument` at the first problem's field, `expected` the schema that fits there. An input that isn't an object,
 * or names a field the command doesn't take, names no field it could fix: `expected` is the whole input's schema, whose
 * `additionalProperties: false` says only its listed fields are allowed. A field the caller made up is never echoed.
 */
const invalidInput = (schema: JsonObject, problems: ReadonlyArray<Problem>) => {
  const path = (problems[0]?.path ?? []).map((segment) => String(asRecord(segment)?.["key"] ?? segment));
  const atField = path.reduce<JsonValue>((at, key) => asRecord(asRecord(at)?.["properties"] ?? null)?.[key] ?? null, schema);
  const message = problems.map((problem) => problem.message).join("; ");
  const field = path.length === 0 ? {} : { field: path.join(".") };
  return { ok: false, refusal: { code: "invalid_argument", message, details: null, ...field, expected: atField ?? schema } } as const;
};

const takesOnly = (fields: Fields) => {
  const names = Object.keys(fields);
  return names.length === 0 ? "This command takes no input." : `This command takes only ${names.join(", ")}.`;
};

const EMPTY_INPUT: JsonObject = { type: "object", properties: {}, required: [], additionalProperties: false };

/** `{anyOf: [{type: "string"}, {type: "null"}]}` as `{type: ["string", "null"]}`, the one form `ployz` reads. */
function nullableAsTypes(value: JsonValue): JsonValue {
  if (Array.isArray(value)) return value.map(nullableAsTypes);
  const node = asRecord(value);
  if (node === null) return value;
  const walked = Object.fromEntries(Object.entries(node).map(([key, item]) => [key, nullableAsTypes(item)]));
  const [first, second, ...rest] = Array.isArray(walked["anyOf"]) ? walked["anyOf"] : [];
  const nonNull = asRecord(first ?? null);
  const isNull = asRecord(second ?? null);
  const type = asString(nonNull?.["type"] ?? null);
  if (rest.length > 0 || nonNull === null || isNull === null || type === null || Object.keys(nonNull).length !== 1) return walked;
  if (Object.keys(isNull).length !== 1 || isNull["type"] !== "null") return walked;
  const { anyOf: _anyOf, ...siblings } = walked;
  return { ...siblings, type: [type, "null"] };
}

export function jsonSchema(schema: Schema.Top): JsonObject {
  return asRecord(nullableAsTypes(asRecord(Schema.toJsonSchemaDocument(schema).schema))) ?? {};
}

/** Effect writes an empty struct as "object or array" and drops an empty `required`; `ployz` reads neither. */
export function inputSchema(input: Schema.Struct<Fields>): JsonObject {
  if (Object.keys(input.fields).length === 0) return EMPTY_INPUT;
  const schema = jsonSchema(input);
  return { ...schema, required: schema["required"] ?? [] };
}

export function defineCommand<const N extends string, F extends Fields, O extends Schema.Top, E = never, R = never>(def: CommandDef<N, F, O, E, R>): Command<N, O, E, R> {
  const { run, input, kind } = def;
  const gate = def.kind === "write" ? def.gate : "never";
  const decode = Schema.decodeUnknownEffect(input);
  const invoke = (caller: Caller, raw: JsonValue, call: CommandCall): Effect.Effect<Called<O["Type"]>, Exclude<E, Refusable>, R | Database> => {
    let started = false;
    let reads = kind === "read";
    // SAFETY: the catchIfs below remove every NotFound and StoreRefused; TypeScript cannot subtract them from a generic `E`.
    return Effect.gen(function* () {
      if (def.personOnly && !personSignedIn(caller)) return refused("forbidden", PERSON_ONLY_REFUSAL);
      const fields = asRecord(raw);
      if (fields === null) return invalidInput(inputSchema(input), [{ message: "Expected the input as an object" }]);
      if (Object.keys(fields).some((key) => !Object.hasOwn(input.fields, key))) return invalidInput(inputSchema(input), [{ message: takesOnly(input.fields) }]);
      const decoded = yield* decode(fields).pipe(Effect.result);
      if (decoded._tag === "Failure") return invalidInput(inputSchema(input), issues(decoded.failure.issue).issues);
      reads = def.kind === "read" || def.reads?.(decoded.success) === true;
      // Every published write lands in the Organization (none names an Environment), so a token limited to Environments can't make one.
      const place = { lands: reads ? "reads" as const : "organization" as const };
      const decision = decide(caller, def.requires, place);
      const lacking = denied(decision);
      const personOnly = gate !== "never" && gate.agentsPropose === true && decision.rule.id === "person:only" && kindOf(caller) === "agent"
        && denied(decide({ role: caller.role, support: caller.support }, def.requires, place)) === null;
      if (lacking !== null && !personOnly) return refused("forbidden", lacking);
      if (gate !== "never" && !reads) {
        const asked = yield* gate.asked(caller, decoded.success);
        const propose = () => proposeCall(caller, null, {
          verb: "call",
          call: { command: def.name, input: fields },
          title: operationTitle(asked.verb, asked.name),
          effects: asked.effects,
          digest: operationDigest(asked),
        }).pipe(Effect.map((refusal) => ({ ok: false, refusal }) as const));
        if (personOnly) return yield* propose();
        const gated = yield* gateOperation(caller, call.approved, { ployz: `ployz ${def.path.join(" ")}`, ...asked });
        // An agent's call that needs a person waits in a proposal holding it, in no Environment, as every published write lands.
        if (!gated.ok && gated.asksPerson !== undefined) return yield* propose();
        if (!gated.ok) return gated;
      }
      started = true;
      return yield* run(caller, decoded.success);
    }).pipe(
      Effect.catchIf((failure) => failure instanceof NotFound, (missing) => Effect.succeed(refused("not_found", missing.message))),
      Effect.catchIf((failure) => failure instanceof StoreRefused, (store) => Effect.succeed({ ok: false, refusal: store.refusal } as const)),
      Effect.map((ran): Called<O["Type"]> => ran.ok ? ran : { ok: false, refusal: { ...ran.refusal, writes: started && !reads ? "unknown" : "none" } }),
      Effect.withSpan("Commands.invoke", { attributes: { command: def.name } }),
    ) as Effect.Effect<Called<O["Type"]>, Exclude<E, Refusable>, R | Database>;
  };
  const { run: _run, ...shown } = def;
  const approverMustHold = gate !== "never" && gate.agentsPropose === true ? def.requires : null;
  return { ...shown, kind, gate: gate === "never" ? "never" : "ask", approverMustHold, removes: def.kind === "write" && def.removes, idempotent: def.kind === "read" || def.idempotent, invoke };
}
