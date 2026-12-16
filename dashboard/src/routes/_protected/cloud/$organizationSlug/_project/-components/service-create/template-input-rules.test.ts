import { describe, expect, it } from "vitest";
import type { TemplateInput } from "@ployz/sdk";
import { inputRuleError } from "./template-input-rules";

const input = (rules: Partial<TemplateInput>): TemplateInput => ({
  key: "ADMIN",
  label: "Admin",
  kind: "secret",
  required: true,
  ...rules,
});

describe("inputRuleError", () => {
  it.each([
    [{ minLength: 8 }, "short", "at least 8 characters"],
    [{ maxLength: 4 }, "too-long", "at most 4 characters"],
    [{ format: "email" as const }, "admin@localhost", "email address"],
    [{ format: "email" as const }, "a b@example.com", "email address"],
    [{ pattern: "[a-z]+" }, "abc1", "must match [a-z]+"],
    [{ pattern: "(?i)abc" }, "abc", "can't be checked here"],
    [{ pattern: "a)|(?:b" }, "ax", "can't be checked here"],
  ])("refuses %j for %s", (rules, value, why) => {
    const error = inputRuleError(input(rules), value);
    expect(error).toContain(why);
    expect(error).not.toContain(value);
  });

  it.each([
    [{ minLength: 8, maxLength: 12 }, "just-right"],
    [{ format: "email" as const }, "admin@example.com"],
    [{ pattern: "[a-z]+" }, "abc"],
  ])("accepts %j for %s", (rules, value) => {
    expect(inputRuleError(input(rules), value)).toBeNull();
  });
});
