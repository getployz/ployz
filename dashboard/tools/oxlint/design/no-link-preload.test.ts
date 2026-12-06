import { RuleTester } from "oxlint/plugins-dev";
import { describe, it } from "vitest";

import { noLinkPreloadRule } from "./no-link-preload.ts";

RuleTester.describe = describe;
RuleTester.it = it;

const filename = "page.tsx";

new RuleTester().run("no-link-preload", noLinkPreloadRule, {
  valid: [
    { filename, code: `<Link to="/servers">Servers</Link>` },
    { filename, code: `<a preload="none" href="/x">x</a>` },
  ],
  invalid: [
    { filename, code: `<Link to="/servers" preload="viewport">Servers</Link>`, errors: [{ messageId: "preload" }] },
    { filename, code: `<Link to="/servers" preload={false}>Servers</Link>`, errors: [{ messageId: "preload" }] },
  ],
});
