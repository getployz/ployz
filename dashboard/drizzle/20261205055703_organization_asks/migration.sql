CREATE TABLE "organization_asks" (
	"organization_id" uuid PRIMARY KEY,
	"server_removals" text DEFAULT 'ask' NOT NULL,
	"changed_by_user_id" uuid,
	"updated_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "organization_asks_server_removals_check" CHECK ("server_removals" in ('ask', 'allow'))
);
--> statement-breakpoint
DROP TABLE "organization_policy";--> statement-breakpoint
ALTER TABLE "organization_asks" ADD CONSTRAINT "organization_asks_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "organization_asks" ADD CONSTRAINT "organization_asks_changed_by_user_id_user_id_fkey" FOREIGN KEY ("changed_by_user_id") REFERENCES "user"("id") ON DELETE SET NULL;--> statement-breakpoint
SELECT organization_change_attach('organization_asks', 'organization_id', 'organization_id');