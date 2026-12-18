ALTER TABLE "machine_enrollment_token" ADD COLUMN "setup_started_at" timestamp with time zone;--> statement-breakpoint
ALTER TABLE "machine_enrollment_token" ADD COLUMN "setup_failure" jsonb;--> statement-breakpoint
ALTER TABLE "machine_install_code" ADD COLUMN "encrypted_code" jsonb;