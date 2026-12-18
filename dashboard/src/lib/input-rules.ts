import type { InputRules } from "@ployz/sdk";

export function inputRules(input: InputRules): InputRules | undefined {
  const rules: InputRules = {};
  if (input.minLength !== undefined) rules.minLength = input.minLength;
  if (input.maxLength !== undefined) rules.maxLength = input.maxLength;
  if (input.pattern !== undefined) rules.pattern = input.pattern;
  if (input.format !== undefined) rules.format = input.format;
  return Object.keys(rules).length > 0 ? rules : undefined;
}

export function inputRuleError(label: string, rules: InputRules, text: string): string | null {
  const length = [...text].length;
  if (rules.minLength !== undefined && length < rules.minLength) {
    return `${label} must be at least ${rules.minLength} characters.`;
  }
  if (rules.maxLength !== undefined && length > rules.maxLength) {
    return `${label} must be at most ${rules.maxLength} characters.`;
  }
  if (rules.format === "email" && !isEmail(text)) {
    return `${label} must be an email address.`;
  }
  if (rules.pattern !== undefined) {
    const pattern = wholeMatch(rules.pattern);
    if (pattern === null) return `${label} can't be checked here. Use the CLI.`;
    if (!pattern.test(text)) return `${label} must match ${rules.pattern}.`;
  }
  return null;
}

function wholeMatch(pattern: string): RegExp | null {
  try {
    new RegExp(pattern, "u");
    return new RegExp(`^(?:${pattern})$`, "u");
  } catch {
    return null;
  }
}

function isEmail(text: string): boolean {
  const at = text.indexOf("@");
  if (at <= 0 || /[\s\p{Cc}]/u.test(text)) return false;
  const domain = text.slice(at + 1);
  return domain.includes(".") && domain.split(".").every((label) => label !== "" && !label.includes("@"));
}
