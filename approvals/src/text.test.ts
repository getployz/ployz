import { expect, test } from "vitest";
import { lookalike, plain } from "./text.ts";

test.each([
  ["warn"], ["https://good.example"], ["shop--production"], ["LOG_LEVEL"], ["Café"], ["naïve café"], ["Привет мир"], ["日本語"],
  ["line one\\u{a}line two"],
])("%s is what it looks like", (text) => {
  expect(lookalike(text)).toBeNull();
});

test.each([
  ["a Latin word with Cyrillic letters", "pауpal", false],
  ["all Cyrillic twins", "аеорс", false],
  ["a zero-width space", "good\u200b.example", false],
  ["a hidden character the Engine escaped", "good\\u{200b}.example", false],
  ["one Cyrillic letter in an address", "https://gоogle.com", false],
  ["a dot leader in an image", "nginx\u2024io", true],
  ["a phonetic letter inside a longer value", "--host=ex\u0251mple.com --quiet", false],
  ["full-width letters", "ｎｇｉｎｘ", true],
  ["an accent in a name", "café", true],
  ["an accent in an address among other text", "--host=apı.example.com --quiet", false],
])("%s is called out", (_, text, name) => {
  expect(lookalike(text, name)).not.toBeNull();
});

test("nothing Cloud names can hide, turn or push away what follows it", () => {
  expect(plain("a\u202Eb\u200B")).toBe("a⟨U+202E⟩b⟨U+200B⟩");
  expect(plain(`ok${" ".repeat(400)}\n\n\n\nApprove`)).toBe("ok⟨400 spaces⟩⟨4 new lines⟩Approve");
});
