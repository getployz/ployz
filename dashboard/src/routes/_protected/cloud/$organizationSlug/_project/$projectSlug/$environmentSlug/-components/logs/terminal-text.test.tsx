// @vitest-environment jsdom
import { cleanup, render } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { TerminalText } from "./terminal-text";

afterEach(cleanup);

it("shows a line rewritten with carriage returns as its last state, without escape codes", () => {
  const output = "(Reading database ... \r(Reading database ... 50%\r(Reading database ... 6220 files and directories currently installed.)\n"
    + "\x1b[2K\x1b[1G\x1b[32mDONE\x1b[0m install apt packages\n";
  const { container } = render(<pre><TerminalText text={output} /></pre>);
  expect(container.textContent).toBe("(Reading database ... 6220 files and directories currently installed.)\nDONE install apt packages\n");
  expect(container.querySelector(".text-success")?.textContent).toBe("DONE");
});

it("replaces a coloured line with a shorter rewrite on the same line", () => {
  const { container } = render(<pre><TerminalText text={"\x1b[33m100% downloading\x1b[0m\r\x1b[2K\x1b[32mDONE\x1b[0m\n"} /></pre>);
  expect(container.textContent).toBe("DONE\n");
});

it("keeps a line that was erased and colour resets from rewritten segments", () => {
  const { container } = render(<pre><TerminalText text={"Downloading…\r\x1b[2K\nnext\n\x1b[32mDONE\r\x1b[0m\nplain"} /></pre>);
  expect(container.textContent).toBe("\nnext\nDONE\nplain");
  expect(container.querySelector(".text-success")?.textContent).toBe("DONE");
});
