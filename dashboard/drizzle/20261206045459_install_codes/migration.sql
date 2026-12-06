CREATE TABLE "machine_install_code" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid(),
	"organization_id" uuid NOT NULL,
	"created_by_user_id" uuid NOT NULL,
	"code_hash" text NOT NULL,
	"key_fingerprint" text NOT NULL,
	"line_key" text NOT NULL,
	"servers" integer NOT NULL,
	"claimed" integer DEFAULT 0 NOT NULL,
	"ingress_closed" boolean DEFAULT false NOT NULL,
	"copied_at" timestamp with time zone,
	"revoked_at" timestamp with time zone,
	"expires_at" timestamp with time zone NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"updated_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "machine_install_code_hash_check" CHECK ("code_hash" ~ '^[0-9a-f]{64}$'),
	CONSTRAINT "machine_install_code_servers_check" CHECK ("servers" between 1 and 100 and "claimed" between 0 and "servers")
);
--> statement-breakpoint
ALTER TABLE "machine_enrollment_token" ADD COLUMN "install_code_id" uuid;--> statement-breakpoint
CREATE INDEX "machine_enrollment_token_install_code_idx" ON "machine_enrollment_token" ("install_code_id");--> statement-breakpoint
CREATE UNIQUE INDEX "machine_install_code_hash_idx" ON "machine_install_code" ("code_hash");--> statement-breakpoint
CREATE INDEX "machine_install_code_fingerprint_idx" ON "machine_install_code" ("key_fingerprint");--> statement-breakpoint
CREATE INDEX "machine_install_code_organization_idx" ON "machine_install_code" ("organization_id");--> statement-breakpoint
ALTER TABLE "machine_enrollment_token" ADD CONSTRAINT "machine_enrollment_token_YaYCmNiKcPTE_fkey" FOREIGN KEY ("install_code_id") REFERENCES "machine_install_code"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "machine_install_code" ADD CONSTRAINT "machine_install_code_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "machine_install_code" ADD CONSTRAINT "machine_install_code_created_by_user_id_user_id_fkey" FOREIGN KEY ("created_by_user_id") REFERENCES "user"("id") ON DELETE RESTRICT;