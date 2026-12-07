CREATE TABLE "organization_passkey_copy" (
	"organization_id" uuid NOT NULL,
	"user_id" uuid,
	"passkey_code" text,
	"sealing_public_key" text,
	"copy" text NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "organization_passkey_copy_pkey" PRIMARY KEY("user_id","passkey_code","sealing_public_key"),
	CONSTRAINT "organization_passkey_copy_sealing_public_key_check" CHECK ("sealing_public_key" ~ '^[A-Za-z0-9+/]{43}=$'),
	CONSTRAINT "organization_passkey_copy_copy_check" CHECK ("copy" ~ '^[A-Za-z0-9+/]{107}=$')
);
--> statement-breakpoint
CREATE INDEX "organization_passkey_copy_organization_idx" ON "organization_passkey_copy" ("organization_id","sealing_public_key");--> statement-breakpoint
ALTER TABLE "organization_passkey_copy" ADD CONSTRAINT "organization_passkey_copy_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "organization_passkey_copy" ADD CONSTRAINT "organization_passkey_copy_passkey_fkey" FOREIGN KEY ("user_id","passkey_code") REFERENCES "passkey"("user_id","code") ON DELETE CASCADE;