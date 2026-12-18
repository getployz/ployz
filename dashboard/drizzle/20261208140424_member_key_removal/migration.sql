CREATE TABLE "member_key_removal" (
	"organization_id" uuid,
	"user_id" uuid,
	"name" text NOT NULL,
	"email" text NOT NULL,
	"passkeys" jsonb NOT NULL,
	"devices" jsonb NOT NULL,
	"steps" jsonb,
	"signing" integer DEFAULT 0 NOT NULL,
	"signed_by" uuid,
	"signed_at" timestamp with time zone,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "member_key_removal_pkey" PRIMARY KEY("organization_id","user_id")
);
--> statement-breakpoint
CREATE TABLE "member_key_removal_server" (
	"organization_id" uuid,
	"user_id" uuid,
	"machine_id" text,
	"signing" integer,
	"removed_at" timestamp with time zone,
	"refusal" text,
	"updated_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "member_key_removal_server_pkey" PRIMARY KEY("organization_id","user_id","machine_id","signing"),
	CONSTRAINT "member_key_removal_server_answer" CHECK (("removed_at" is null) <> ("refusal" is null))
);
--> statement-breakpoint
CREATE TABLE "user_device" (
	"user_id" uuid,
	"code" text,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "user_device_pkey" PRIMARY KEY("user_id","code"),
	CONSTRAINT "user_device_code_shape" CHECK ("code" ~ '^[a-z2-7]{10}$')
);
--> statement-breakpoint
ALTER TABLE "member_key_removal" ADD CONSTRAINT "member_key_removal_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "member_key_removal_server" ADD CONSTRAINT "member_key_removal_server_gU6d3Dcu2WnD_fkey" FOREIGN KEY ("organization_id","user_id") REFERENCES "member_key_removal"("organization_id","user_id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "user_device" ADD CONSTRAINT "user_device_user_id_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "user"("id") ON DELETE CASCADE;--> statement-breakpoint
INSERT INTO "user_device" ("user_id", "code") SELECT DISTINCT "user_id", "device_code" FROM "session" WHERE "device_code" ~ '^[a-z2-7]{10}$' ON CONFLICT DO NOTHING;
