import { describe, expect, it } from "vitest";
import { joinArgs, firstShellOnlyToken, splitArgs } from "./command-args";

describe("command arguments", () => {
  it("reads back every argument list it shows", () => {
    for (const args of [["snuba", "bootstrap", "--force"], ["sh", "-c", "a && b"], ["echo", "it's", ""], ["grep", "a\\b", '"q"']]) {
      expect(splitArgs(joinArgs(args))).toEqual(args);
    }
  });

  it("warns on what only a shell runs, even after a switch from a shell", () => {
    expect(firstShellOnlyToken(joinArgs(splitArgs("migrate && serve")))).toBe("&&");
    expect(firstShellOnlyToken("serve --port $PORT")).toBe("$PORT");
    expect(firstShellOnlyToken("echo '$HOME && done'")).toBeNull();
  });
});
