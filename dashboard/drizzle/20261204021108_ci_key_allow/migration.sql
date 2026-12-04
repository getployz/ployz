ALTER TABLE "organization_policy" ADD COLUMN "token_id" uuid;--> statement-breakpoint
DROP INDEX "organization_policy_slot_idx";--> statement-breakpoint
CREATE UNIQUE INDEX "organization_policy_slot_idx" ON "organization_policy" ("organization_id","action",coalesce("environment_id", ''),coalesce("kind", ''),coalesce("token_id"::text, ''));--> statement-breakpoint
ALTER TABLE "organization_policy" ADD CONSTRAINT "organization_policy_token_id_organization_token_id_fkey" FOREIGN KEY ("token_id") REFERENCES "organization_token"("id") ON DELETE CASCADE;