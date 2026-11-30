CREATE TABLE "organization_setup" (
	"organization_id" uuid PRIMARY KEY,
	"traffic" text,
	"tunnel_zone" text,
	"completed_at" timestamp with time zone,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"updated_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "organization_setup_traffic_check" CHECK ("traffic" is null or "traffic" in ('public','tunnel')),
	CONSTRAINT "organization_setup_zone_check" CHECK (coalesce("traffic" = 'tunnel', false) = ("tunnel_zone" is not null)
    and ("tunnel_zone" is null or "tunnel_zone" ~ '^[a-z0-9.-]+\.[a-z0-9-]+$'))
);
--> statement-breakpoint
CREATE TABLE "passkey" (
	"user_id" uuid,
	"code" text,
	"credential_id" text NOT NULL,
	"algorithm" text NOT NULL,
	"public_key" text NOT NULL,
	"account" text NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "passkey_pkey" PRIMARY KEY("user_id","code"),
	CONSTRAINT "passkey_code_shape" CHECK ("code" ~ '^[a-z2-7]{10}$'),
	CONSTRAINT "passkey_algorithm" CHECK ("algorithm" in ('es256', 'eddsa')),
	CONSTRAINT "passkey_key_shape" CHECK ("public_key" ~ '^[A-Za-z0-9_-]+$')
);
--> statement-breakpoint
-- Each person keeps every passkey they filed in any Organization, from when they first filed it.
INSERT INTO "passkey" ("user_id", "code", "credential_id", "algorithm", "public_key", "account", "created_at")
SELECT DISTINCT ON ("user_id", "code") "user_id", "code", "credential_id", "algorithm", "public_key", "account", "created_at"
FROM "passkey_request" ORDER BY "user_id", "code", "created_at";--> statement-breakpoint
DROP TABLE "passkey_request";--> statement-breakpoint
ALTER TABLE "organization_setup" ADD CONSTRAINT "organization_setup_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "passkey" ADD CONSTRAINT "passkey_user_id_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "user"("id") ON DELETE CASCADE;--> statement-breakpoint
-- Organizations from before Setup are past it already.
INSERT INTO "organization_setup" ("organization_id", "completed_at") SELECT "id", now() FROM "organization";--> statement-breakpoint
SELECT organization_change_attach('organization_setup', 'organization_id', 'organization_id');
