CREATE TABLE "organization_policy" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid(),
	"organization_id" uuid NOT NULL,
	"effect" text NOT NULL,
	"action" text NOT NULL,
	"environment_id" text,
	"kind" text,
	"created_by_user_id" uuid,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "organization_policy_effect_check" CHECK ("effect" in ('allow', 'ask', 'deny')),
	CONSTRAINT "organization_policy_kind_check" CHECK ("kind" is null or "kind" in ('full', 'agent', 'ci'))
);
--> statement-breakpoint
ALTER TABLE "operation_proposals" ADD COLUMN "via" text;--> statement-breakpoint
CREATE INDEX "organization_policy_organization_id_idx" ON "organization_policy" ("organization_id");--> statement-breakpoint
CREATE UNIQUE INDEX "organization_policy_slot_idx" ON "organization_policy" ("organization_id","action",coalesce("environment_id", ''),coalesce("kind", ''));--> statement-breakpoint
ALTER TABLE "organization_policy" ADD CONSTRAINT "organization_policy_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "organization_policy" ADD CONSTRAINT "organization_policy_created_by_user_id_user_id_fkey" FOREIGN KEY ("created_by_user_id") REFERENCES "user"("id") ON DELETE SET NULL;--> statement-breakpoint
SELECT organization_change_attach('organization_policy', 'organization_id', 'id');
