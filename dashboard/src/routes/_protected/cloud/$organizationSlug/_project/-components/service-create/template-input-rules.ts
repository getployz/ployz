import type { TemplateInput } from "@ployz/sdk";

export function inputRuleError(input: TemplateInput, text: string): string | null {
  const length = [...text].length;
  if (input.minLength !== undefined && length < input.minLength) {
    return `${input.label} must be at least ${input.minLength} characters.`;
  }
  if (input.maxLength !== undefined && length > input.maxLength) {
    return `${input.label} must be at most ${input.maxLength} characters.`;
  }
  if (input.format === "email" && !isEmail(text)) {
    return `${input.label} must be an email address.`;
  }
  if (input.pattern !== undefined) {
    const pattern = wholeMatch(input.pattern);
    if (pattern === null) return `${input.label} can't be checked here. Install it with the CLI.`;
    if (!pattern.test(text)) return `${input.label} must match ${input.pattern}.`;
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
