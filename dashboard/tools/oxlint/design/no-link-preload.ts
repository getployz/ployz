import { defineRule } from "@oxlint/plugins";

export const noLinkPreloadRule = defineRule({
  meta: {
    type: "problem",
    docs: { description: "The router preloads a page on intent; a Link's own `preload` reads every page a list shows." },
    messages: {
      preload: "Drop `preload`: the router already preloads on hover and focus, and viewport preloading read every listed page.",
    },
  },
  createOnce(context) {
    return {
      JSXOpeningElement(node) {
        if (node.name.type !== "JSXIdentifier" || node.name.name !== "Link") return;
        for (const attribute of node.attributes) {
          if (attribute.type === "JSXAttribute" && attribute.name.type === "JSXIdentifier" && attribute.name.name === "preload") {
            context.report({ node: attribute, messageId: "preload" });
          }
        }
      },
    };
  },
});
