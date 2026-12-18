import { createServerFn } from "@tanstack/react-start";
import { setResponseHeader } from "@tanstack/react-start/server";
import { Effect, Schema } from "effect";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";
import type { CatalogTemplate } from "./template-catalog";
import { readCatalogTemplates, readTemplateSpec, type TemplateCatalogError } from "./template-catalog.server";
import { type TemplateSpec } from "#/modules/config-store/store-view-types";

/** A catalog read: its answer, or why it failed in words a person reads. */
export type CatalogResult<T> = { ok: true; value: T } | { ok: false; message: string };

const answered = <T,>(read: Effect.Effect<T, TemplateCatalogError>) => {
  setResponseHeader("cache-control", "private, no-store");
  return read.pipe(
    Effect.map((value): CatalogResult<T> => ({ ok: true, value })),
    Effect.catch((error) => Effect.succeed<CatalogResult<T>>({ ok: false, message: error.message })),
  );
};

export const readCatalogTemplatesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .handler(({ context }) => runActor(context, answered<CatalogTemplate[]>(readCatalogTemplates())));

export const readTemplateSpecServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ id: Schema.NonEmptyString, variant: Schema.optional(Schema.NonEmptyString) })))
  .handler(({ context, data }) => runActor(context, answered<TemplateSpec>(readTemplateSpec(data.id, data.variant))));
