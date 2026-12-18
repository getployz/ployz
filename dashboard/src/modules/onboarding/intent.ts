import { Schema } from "effect";

export const IntentSearch = Schema.Struct({
  template: Schema.optional(Schema.String),
  image: Schema.optional(Schema.String),
  repo: Schema.optional(Schema.String),
});
export type IntentSearch = typeof IntentSearch.Type;

export type Intent =
  | { readonly kind: "template"; readonly template: string }
  | { readonly kind: "image"; readonly image: string }
  | { readonly kind: "repo"; readonly repo: string }
  | { readonly kind: "none" };

export function intentOf(search: IntentSearch): Intent {
  if (search.template) return { kind: "template", template: search.template };
  if (search.image) return { kind: "image", image: search.image };
  if (search.repo) return { kind: "repo", repo: search.repo };
  return { kind: "none" };
}

export function intentSearch(intent: Intent): IntentSearch {
  switch (intent.kind) {
    case "template": return { template: intent.template };
    case "image": return { image: intent.image };
    case "repo": return { repo: intent.repo };
    case "none": return {};
  }
}

export const carriedIntent = (search: IntentSearch): IntentSearch => intentSearch(intentOf(search));
