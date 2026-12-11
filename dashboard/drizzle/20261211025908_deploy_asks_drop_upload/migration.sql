UPDATE "deploy_asks" SET "settled" = 'discarded' WHERE "settled" = 'replaced';--> statement-breakpoint
UPDATE "deploy_asks" SET "settled" = 'discarded', "settled_at" = now() WHERE "settled" IS NULL AND "upload" IS NOT NULL AND jsonb_array_length("keys") = 0;--> statement-breakpoint
ALTER TABLE "deploy_asks" DROP COLUMN "upload";--> statement-breakpoint
ALTER TABLE "deploy_asks" DROP COLUMN "message";--> statement-breakpoint
ALTER TABLE "deploy_asks" DROP CONSTRAINT "deploy_asks_settled_check", ADD CONSTRAINT "deploy_asks_settled_check" CHECK ("settled" is null or "settled" in ('deployed','discarded'));