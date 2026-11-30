ALTER TABLE "device_request" ADD COLUMN "cluster" text;--> statement-breakpoint
ALTER TABLE "device_request" ADD COLUMN "members" jsonb;--> statement-breakpoint
ALTER TABLE "device_request" ADD COLUMN "approval" text;--> statement-breakpoint
ALTER TABLE "device_request" ADD COLUMN "approved_at" timestamp with time zone;