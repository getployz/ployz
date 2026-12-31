import { defineRule } from "@oxlint/plugins";
import type { ESTree } from "@oxlint/plugins";

import { childNodes, propertyName } from "../shared/ast.ts";

type VisitorKeys = Readonly<Record<string, readonly string[]>>;

const isFunction = (node: ESTree.Node) =>
  node.type === "ArrowFunctionExpression" || node.type === "FunctionExpression" || node.type === "FunctionDeclaration";

/** Whether running `node` waits, leaving out functions it only makes. */
const waits = (node: ESTree.Node, visitorKeys: VisitorKeys): boolean =>
  node.type === "AwaitExpression" || (!isFunction(node) && childNodes(node, visitorKeys).some((child) => waits(child, visitorKeys)));

/** `machine` or `server.machine`, a browser's connection to one Server. */
const isMachine = (node: ESTree.Node) =>
  (node.type === "Identifier" && node.name === "machine")
  || (node.type === "MemberExpression" && !node.computed && propertyName(node.property) === "machine");

/** `fleet.reached` or `fleet.servers`. */
const isFleetServers = (node: ESTree.Node) =>
  node.type === "MemberExpression" && !node.computed
  && (propertyName(node.property) === "reached"
    || (propertyName(node.property) === "servers" && node.object.type === "Identifier" && node.object.name === "fleet"));

/** `within(machine.call(...), ms)`. */
const isLimited = ({ parent }: ESTree.CallExpression) =>
  parent.type === "CallExpression" && parent.callee.type === "Identifier" && parent.callee.name === "within";

const hasSignal = (options: ESTree.Node | undefined) =>
  options?.type === "ObjectExpression"
  && options.properties.some((property) => property.type === "Property" && propertyName(property.key) === "signal");

/** One Server that is off or hung must not hold up a page the others can fill. */
export const serversAnswerInTimeRule = defineRule({
  meta: {
    type: "problem",
    docs: { description: "Require every browser read of a Server to have a time limit, and Servers to be asked at once." },
    messages: {
      noLimit: "This waits forever for a Server that hangs. Use `ask(machine, command, payload)` from #/modules/live-cluster/live-cluster, which gives up after ANSWER_MS, or `askAll(fleet, command, payload)` for every Server.",
      noSignal: "This stream waits forever for a Server that hangs. Pass `{ signal }` and abort it after ANSWER_MS.",
      oneAtATime: "This asks Servers one after another, so one that is off holds up the rest. Use `askAll(fleet, command, payload)` from #/modules/live-cluster/live-cluster, which also names the Servers that didn't answer.",
    },
  },
  create(context) {
    return {
      CallExpression(node) {
        const { callee } = node;
        if (callee.type !== "MemberExpression" || callee.computed || !isMachine(callee.object)) return;
        const method = propertyName(callee.property);
        if (method === "call" && !isLimited(node)) context.report({ node, messageId: "noLimit" });
        if (method === "stream" && !hasSignal(node.arguments[2])) context.report({ node, messageId: "noSignal" });
      },
      ForOfStatement(node) {
        if (isFleetServers(node.right) && waits(node.body, context.sourceCode.visitorKeys)) context.report({ node, messageId: "oneAtATime" });
      },
    };
  },
});
