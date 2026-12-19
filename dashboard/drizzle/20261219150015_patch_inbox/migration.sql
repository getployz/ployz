CREATE TABLE "visitor_key" (
	"organization_id" uuid PRIMARY KEY,
	"public_key" text NOT NULL,
	"encrypted_seed" jsonb NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE TABLE "draft_patch" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid(),
	"organization_id" uuid NOT NULL,
	"namespace" text NOT NULL,
	"kind" text NOT NULL,
	"author" jsonb NOT NULL,
	"title" text,
	"patch" jsonb NOT NULL,
	"revision" integer DEFAULT 1 NOT NULL,
	"source_key" text,
	"skipped" jsonb,
	"closed_at" timestamp with time zone,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"updated_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "draft_patch_kind_check" CHECK ("kind" in ('staging', 'proposal'))
);
--> statement-breakpoint
CREATE UNIQUE INDEX "draft_patch_staging_idx" ON "draft_patch" ("organization_id","namespace") WHERE "kind" = 'staging';--> statement-breakpoint
CREATE UNIQUE INDEX "draft_patch_source_idx" ON "draft_patch" ("organization_id","source_key");--> statement-breakpoint
CREATE INDEX "draft_patch_namespace_idx" ON "draft_patch" ("organization_id","namespace");--> statement-breakpoint
ALTER TABLE "visitor_key" ADD CONSTRAINT "visitor_key_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "draft_patch" ADD CONSTRAINT "draft_patch_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;