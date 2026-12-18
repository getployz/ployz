ALTER TABLE "device_request" ADD COLUMN "requested_by" uuid;--> statement-breakpoint
ALTER TABLE "device_request" ADD COLUMN "refusal" jsonb;--> statement-breakpoint
ALTER TABLE "device_request" ADD CONSTRAINT "device_request_requested_by_user_id_fkey" FOREIGN KEY ("requested_by") REFERENCES "user"("id") ON DELETE CASCADE;