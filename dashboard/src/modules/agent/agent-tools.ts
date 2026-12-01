import { type AgentTurn, type Answer, agentResume, agentStart as start, agentTools, type Ask, type JsonValue, type Place, type PublishedCommand, type Step, type ToolResult, type Write } from "@ployz/sdk";
import { Effect } from "effect";
import { inputSchema, jsonSchema } from "#/modules/commands/define";
import { COMMANDS } from "#/modules/commands/registry.server";

/** Cloud's commands offered to agents, as the catalog lists and runs them beside its compiled tools. */
const PUBLISHED: ReadonlyArray<PublishedCommand> = COMMANDS.filter((command) => command.agents).map((command) => ({
  name: command.name,
  title: command.title,
  about: command.about,
  input: inputSchema(command.input),
  output: jsonSchema(command.output),
  writes: command.kind === "write",
  asks: command.gate === "ask",
  removes: command.removes,
  idempotent: command.idempotent,
  open_world: command.openWorld,
}));

export const CATALOG = agentTools(PUBLISHED);

// The turn steps, for the runner, which imports only types from the SDK.
export { agentResume };
export const agentStart = (tool: string, input: JsonValue, place: Place, key: string): AgentTurn => start(tool, input, place, key, PUBLISHED);

/** Every tool whose write may wait on a human. */
export const GATED = new Set(CATALOG.tools.flatMap((tool) => tool.gate === "never" ? [] : [tool.name]));

type Paused = { step: Extract<Step, { step: "write" | "done" }>; state: AgentTurn["state"] };

export const untilWrite = <E, R>(turn: AgentTurn, read: (ask: Ask) => Effect.Effect<Answer, E, R>) =>
  Effect.gen(function* (): Effect.fn.Return<Paused, E, R> {
    let { step, state } = turn;
    for (;;) {
      if (step.step === "write" || step.step === "done") return { step, state };
      if (step.step === "wait") yield* Effect.sleep(step.ms);
      const answers = yield* Effect.all((step.step === "read" ? step.asks : step.then).map(read), { concurrency: "unbounded" });
      ({ step, state } = agentResume(state, answers));
    }
  });

export const finish = <E, R>(
  turn: AgentTurn,
  read: (ask: Ask) => Effect.Effect<Answer, E, R>,
  write: (write: Write) => Effect.Effect<Answer, E, R>,
) => Effect.gen(function* (): Effect.fn.Return<ToolResult, E, R> {
  let next = turn;
  for (;;) {
    const { step, state } = yield* untilWrite(next, read);
    if (step.step === "done") return step.result;
    next = agentResume(state, [yield* write(step.write)]);
  }
});
