import { defineRule } from "@oxlint/plugins";
import type { ESTree } from "@oxlint/plugins";

import { childNodes, propertyName } from "../shared/ast.ts";

type VisitorKeys = Readonly<Record<string, readonly string[]>>;

const isFunction = (node: ESTree.Node) =>
  node.type === "ArrowFunctionExpression" || node.type === "FunctionExpression" || node.type === "FunctionDeclaration";

const waits = (node: ESTree.Node, visitorKeys: VisitorKeys): boolean =>
  node.type === "AwaitExpression" || (!isFunction(node) && childNodes(node, visitorKeys).some((child) => waits(child, visitorKeys)));

const isNamedMachine = (node: ESTree.Node) =>
  (node.type === "Identifier" && node.name === "machine")
  || (node.type === "MemberExpression" && !node.computed && propertyName(node.property) === "machine");

const isFleetList = (node: ESTree.Node) =>
  node.type === "MemberExpression" && !node.computed
  && node.object.type === "Identifier" && node.object.name === "fleet"
  && ["reached", "servers"].includes(propertyName(node.property) ?? "");

const isWrappedInWithin = ({ parent }: ESTree.CallExpression) =>
  parent.type === "CallExpression" && parent.callee.type === "Identifier" && parent.callee.name === "within";

const hasSignal = (options: ESTree.Node | undefined) =>
  options?.type === "ObjectExpression"
  && options.properties.some((property) => property.type === "Property" && propertyName(property.key) === "signal");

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
        if (callee.type !== "MemberExpression" || callee.computed || !isNamedMachine(callee.object)) return;
        const method = propertyName(callee.property);
        if (method === "call" && !isWrappedInWithin(node)) context.report({ node, messageId: "noLimit" });
        if (method === "stream" && !hasSignal(node.arguments[2])) context.report({ node, messageId: "noSignal" });
      },
      ForOfStatement(node) {
        if (isFleetList(node.right) && waits(node.body, context.sourceCode.visitorKeys)) context.report({ node, messageId: "oneAtATime" });
      },
    };
  },
});
