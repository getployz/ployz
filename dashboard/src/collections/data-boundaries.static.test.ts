import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { describe, expect, it } from "vitest";
import { API } from "typescript/unstable/sync";
import type { Node, SourceFile } from "typescript/unstable/ast";
import {
  isAwaitExpression,
  isCallExpression,
  isIdentifier,
  isImportDeclaration,
  isMethodDeclaration,
  isNamedImports,
  isObjectLiteralExpression,
  isPropertyAccessExpression,
  isPropertyAssignment,
  isShorthandPropertyAssignment,
  isStringLiteral,
  isVariableDeclaration,
} from "typescript/unstable/ast/is";

const root = process.cwd();
const SRC = join(root, "src");
const DATA_FILE =/^collections\/[^/]+\.ts$|\.collection\.ts$|\.queries\.ts$|\.stream\.ts$/;
const CREATES_SOURCE = /\b(createApiCollection|createChangeCollection|queryCollectionOptions|localOnlyCollectionOptions|liveQueryCollectionOptions|queryOptions|infiniteQueryOptions|createCollection|collectionOptions)\s*[<(]|\bqueryFn\s*:/;
// The first line of a data file: /** @data-source <kind>: <freshness> */
const DATA_SOURCE_HEADER = /^\/\*\* @data-source (\S+?): (.+) \*\/$/;
const DATA_SOURCE_KINDS = ["org-store", "runtime", "remote"];
const ROUTE_DATA_MODULE = /(^|[./])route-data$/;

/** Hook files outside data files that await the server without making UI wait on it. */
const HOOK_FILES_NOT_COMMANDS = {
};

/** UI that waits for the server, and why. Everything else applies writes optimistically. */
const COMMAND_FILES = {
  "modules/devices/device-trust.tsx": "waits on the passkey prompt, then keeps the answer for the terminal; nothing shows approved before both land",
  "modules/passkeys/use-add-passkey.ts": "adding a passkey waits on the browser's authenticator and on the server, which assigns its code",
  "modules/onboarding/onboarding.hooks.ts": "finishing onboarding waits on the server's check that the traffic plan is chosen, then on the Organization's gate opening",
  "routes/_protected/cloud/$organizationSlug/_org/~/billing.tsx": "checkout and the billing portal involve money",
  "modules/billing/use-embedded-checkout.ts": "checkout involves money",
  "routes/_protected/cloud/$organizationSlug/_org/-components/github-settings.tsx": "linking a GitHub account checks the signed offer against GitHub, and a disconnect answers with the account's uninstall link",
  "routes/_protected/cloud/$organizationSlug/_org/-components/forget-servers-dialog.tsx": "forgetting the Servers is destructive: it tries every Server again and forgets only when none answers",
  "routes/_protected/cloud/$organizationSlug/_org/-components/integrations.tsx": "Connect and Turn off run on every Server, and the card lists each Server that refused the key, so it waits for their answers",
  "routes/_protected/cloud/index.tsx": "the server creates the new organization and its slug, which the page then opens",
  "routes/connect.tsx": "the answer sends the browser to the agent's callback, a URL only the server builds",
  "routes/_protected/cloud/$organizationSlug/_org/-components/trust-asks-section.tsx": "trusting a passkey waits on the identity step and then on every Server, which each check the approval before they trust it",
  "modules/key-removal/use-sign-key-removal.ts": "removing a former member's keys waits on the passkey and then on every Server, which each check the signature",
  "modules/live-cluster/live-cluster-provider.tsx": "connecting waits on the passkey prompt and on every Server trusting this visit's key; nothing reads a Server before both land",
  "modules/live-cluster/use-deploy.ts": "a Deploy waits on the passkey prompt and on Cloud taking the signed plan; it can't be shown as started before both land",
  "modules/live-cluster/ui/deploy-on-push.tsx": "turning off deploy on push waits on the passkey prompt and then on every Server, whose own answer is the only thing that may say it's off",
  "routes/_protected/cloud/$organizationSlug/_org/-components/organization-danger.tsx": "deleting an organization is destructive and waits on its Servers letting go",
  "modules/machines/region-names.tsx": "the rename dialog stays open until Cloud saves every name, so a refused name shows in it",
};

function walk(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? walk(path) : [path];
  });
}

const sources = walk(SRC)
  .map((path) => relative(SRC, path))
  .filter((path) => /\.tsx?$/.test(path) && !/\.test\.tsx?$/.test(path) && !path.startsWith("test/") && path !== "routeTree.gen.ts")
  .map((path) => ({ path, text: readFileSync(join(SRC, path), "utf8") }));

function filesMatching(pattern: RegExp) {
  return sources.filter(({ text }) => pattern.test(text)).map(({ path }) => path).sort();
}

describe("data boundaries", () => {
  it("creates every data source in a data file that declares its kind", () => {
    const declared = sources.flatMap(({ path, text }) => {
      const header = DATA_SOURCE_HEADER.exec(text.split("\n", 1)[0] ?? "");
      return header ? [{ path, kind: header[1] ?? "", freshness: header[2] ?? "" }] : [];
    });
    expect(filesMatching(CREATES_SOURCE), "Start the file with `/** @data-source <kind>: <freshness> */`").toEqual(declared.map(({ path }) => path).sort());
    expect(declared.filter(({ kind }) => !DATA_SOURCE_KINDS.includes(kind)).map(({ path }) => path), `The kind is one of ${DATA_SOURCE_KINDS.join(", ")}`).toEqual([]);
    expect(declared.filter(({ path }) => !DATA_FILE.test(path)).map(({ path }) => path), "Name data files *.collection.ts, *.queries.ts, or *.stream.ts").toEqual([]);
  });

  it("derives views in live queries, never as collections", () => {
    expect(filesMatching(/\b(liveQueryCollectionOptions|createLiveQueryCollection)\b/), "Shape rows in the source's queryFn, or query it with useLiveQuery").toEqual([]);
  });

  it("keeps loaders to route decisions and prefetches, and gives every Query read a freshness", () => {
    const api = new API({ cwd: root });
    const configPath = `${root}/tsconfig.json`;
    try {
      const snapshot = api.updateSnapshot({ openProject: configPath });
      try {
        const project = snapshot.getProject(configPath);
        if (!project) throw new Error(`TypeScript project not found: ${configPath}`);
        const violations: string[] = [];
        const awaitingUi = new Set<string>();
        const at = (source: SourceFile, node: Node, message: string) => {
          const line = source.text.slice(0, node.pos).split("\n").length;
          violations.push(`${relative(SRC, source.fileName)}:${line} ${message}`);
        };
        const calleeName = (node: Node) => {
          if (!isCallExpression(node)) return null;
          if (isIdentifier(node.expression)) return node.expression.text;
          if (isPropertyAccessExpression(node.expression)) return node.expression.name.text;
          return null;
        };

        for (const file of project.rootFiles) {
          if (!file.startsWith(`${SRC}/`) || file.endsWith(".d.ts") || /\.test\.tsx?$/.test(file)) continue;
          const source = project.program.getSourceFile(file);
          if (!source) continue;
          const isRoute = file.startsWith(`${SRC}/routes/`);
          // Only Org Store tables in collections/ inherit the createApiCollection staleTime default.
          const isCollectionsFile = file.startsWith(`${SRC}/collections/`);
          // Command hooks elsewhere are UI too: components wait through them. Data files only read.
          const path = relative(SRC, file);
          const isHookFile = /\bexport (function|const) use[A-Z]/.test(source.text) && !DATA_FILE.test(path) && !(path in HOOK_FILES_NOT_COMMANDS);
          const isUi = isRoute || file.endsWith(".tsx") || isHookFile;
          const serverCalls = new Set<string>();
          const importedFrom = new Map<string, string>();
          for (const statement of source.statements) {
            if (!isImportDeclaration(statement) || !isStringLiteral(statement.moduleSpecifier)) continue;
            const bindings = statement.importClause?.namedBindings;
            if (bindings && isNamedImports(bindings)) {
              for (const element of bindings.elements) importedFrom.set(element.name.text, statement.moduleSpecifier.text);
            }
          }

          const checkLoader = (body: Node) => {
            body.forEachChild(function inLoader(inner) {
              if (isAwaitExpression(inner)) {
                const name = calleeName(inner.expression);
                const from = name ? importedFrom.get(name) : undefined;
                // The session read is isomorphic: the client reads it from memory.
                const allowed = (name && /^(require|prefetch)[A-Z]/.test(name) && from !== undefined && ROUTE_DATA_MODULE.test(from))
                  || (name === "getAuthSession" && from?.endsWith("auth/auth"));
                if (!allowed) at(source, inner, "loaders may await only require*/prefetch* helpers from a *.route-data.ts file");
              }
              const name = calleeName(inner);
              if (name && (/ServerFn$/.test(name) || ["ensureQueryData", "prefetchQuery", "fetchQuery", "preload", "preloadCollection"].includes(name))) {
                at(source, inner, `loaders must not call ${name}; add a require*/prefetch* helper`);
              }
              inner.forEachChild(inLoader);
            });
          };
          const isLoaderName = (name: Node) => isIdentifier(name) && ["loader", "beforeLoad"].includes(name.text);
          const property = (options: Node, name: string) => isObjectLiteralExpression(options)
            ? options.properties.find((entry) => isPropertyAssignment(entry) && isIdentifier(entry.name) && entry.name.text === name)
            : undefined;

          source.forEachChild(function visit(node) {
            if (isRoute && isPropertyAssignment(node) && isLoaderName(node.name)) {
              if (isIdentifier(node.initializer)) at(source, node, "write loaders inline so their awaits can be checked");
              else checkLoader(node.initializer);
            }
            if (isRoute && isMethodDeclaration(node) && isLoaderName(node.name) && node.body) checkLoader(node.body);
            if (isRoute && isShorthandPropertyAssignment(node) && isLoaderName(node.name)) at(source, node, "write loaders inline so their awaits can be checked");
            if (isVariableDeclaration(node) && isIdentifier(node.name) && node.initializer && calleeName(node.initializer) === "useServerFn") {
              serverCalls.add(node.name.text);
            }
            if (isUi && isAwaitExpression(node)) {
              const awaited = node.expression;
              const awaitedName = calleeName(awaited);
              if (awaitedName && (/ServerFn$/.test(awaitedName) || serverCalls.has(awaitedName))) {
                awaitingUi.add(relative(SRC, source.fileName));
              }
            }
            const name = calleeName(node);
            if (name && isCallExpression(node)) {
              const options = node.arguments[0];
              if (["queryOptions", "infiniteQueryOptions"].includes(name) && !(options && property(options, "staleTime"))) {
                at(source, node, `${name} must declare staleTime in its options literal`);
              }
            }
            const queryFn = isObjectLiteralExpression(node) ? property(node, "queryFn") : undefined;
            const fetches = queryFn && isPropertyAssignment(queryFn) && !(isIdentifier(queryFn.initializer) && queryFn.initializer.text === "skipToken");
            if (fetches && !isCollectionsFile && !property(node, "staleTime")) {
              at(source, node, "options with a queryFn must declare staleTime");
            }
            node.forEachChild(visit);
          });
        }
        expect(violations).toEqual([]);
        expect([...awaitingUi].sort(), "Make the write optimistic, or list a command with its reason").toEqual(Object.keys(COMMAND_FILES).sort());
      } finally {
        snapshot.dispose();
      }
    } finally {
      api.close();
    }
  });
});
