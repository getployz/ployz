CREATE TABLE "passkey_trust_ask" (
	"organization_id" uuid,
	"user_id" uuid,
	"passkey_code" text,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "passkey_trust_ask_pkey" PRIMARY KEY("organization_id","user_id","passkey_code")
);
--> statement-breakpoint
ALTER TABLE "passkey_trust_ask" ADD CONSTRAINT "passkey_trust_ask_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "passkey_trust_ask" ADD CONSTRAINT "passkey_trust_ask_passkey_fkey" FOREIGN KEY ("user_id","passkey_code") REFERENCES "passkey"("user_id","code") ON DELETE CASCADE;