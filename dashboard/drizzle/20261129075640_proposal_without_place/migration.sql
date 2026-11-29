ALTER TABLE "operation_proposals" ALTER COLUMN "environment_id" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "operation_proposals" ALTER COLUMN "project" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "operation_proposals" ALTER COLUMN "environment" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "operation_proposals" ALTER COLUMN "namespace" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "operation_proposals" ADD CONSTRAINT "operation_proposals_place_check" CHECK (("environment_id" is null) = ("project" is null) and ("environment_id" is null) = ("environment" is null));