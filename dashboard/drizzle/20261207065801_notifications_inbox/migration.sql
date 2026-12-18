CREATE TABLE "notification" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid(),
	"organization_id" uuid NOT NULL,
	"kind" text NOT NULL,
	"dedupe_key" text NOT NULL,
	"severity" text NOT NULL,
	"status" text DEFAULT 'active' NOT NULL,
	"title" text NOT NULL,
	"body" text NOT NULL,
	"target" jsonb,
	"resource_kind" text,
	"resource_id" text,
	"count" integer DEFAULT 1 NOT NULL,
	"auto_resolve_at" timestamp with time zone,
	"resolved_at" timestamp with time zone,
	"resolved_by_user_id" uuid,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"updated_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "notification_kind_check" CHECK ("kind" in ('uptime','deploy-failed','upgrade-failed','crash')),
	CONSTRAINT "notification_severity_check" CHECK ("severity" in ('destructive','warning','info')),
	CONSTRAINT "notification_status_check" CHECK ("status" in ('active','resolved')),
	CONSTRAINT "notification_resource_kind_check" CHECK ("resource_kind" is null or "resource_kind" in ('service','environment','server','deployment'))
);
--> statement-breakpoint
CREATE TABLE "notification_receipt" (
	"notification_id" uuid,
	"user_id" uuid,
	"read_at" timestamp with time zone,
	"dismissed_at" timestamp with time zone,
	CONSTRAINT "notification_receipt_pkey" PRIMARY KEY("notification_id","user_id")
);
--> statement-breakpoint
ALTER TABLE "notification_preference" ADD COLUMN "in_app" boolean DEFAULT true NOT NULL;--> statement-breakpoint
ALTER TABLE "notification_preference" ALTER COLUMN "channel" SET DEFAULT 'email';--> statement-breakpoint
CREATE UNIQUE INDEX "notification_active_dedupe_uidx" ON "notification" ("organization_id","dedupe_key") WHERE "status" = 'active';--> statement-breakpoint
CREATE INDEX "notification_org_status_updated_idx" ON "notification" ("organization_id","status","updated_at" DESC NULLS LAST);--> statement-breakpoint
CREATE INDEX "notification_status_updated_idx" ON "notification" ("status","updated_at" DESC NULLS LAST);--> statement-breakpoint
CREATE INDEX "notification_active_resource_idx" ON "notification" ("organization_id","resource_kind","resource_id") WHERE "status" = 'active';--> statement-breakpoint
CREATE INDEX "notification_auto_resolve_idx" ON "notification" ("auto_resolve_at") WHERE "status" = 'active' and "auto_resolve_at" is not null;--> statement-breakpoint
CREATE INDEX "notification_active_summary_idx" ON "notification" ("organization_id","id","kind","severity","auto_resolve_at") WHERE "status" = 'active';--> statement-breakpoint
CREATE INDEX "notification_receipt_user_idx" ON "notification_receipt" ("user_id","notification_id");--> statement-breakpoint
ALTER TABLE "notification" ADD CONSTRAINT "notification_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "notification" ADD CONSTRAINT "notification_resolved_by_user_id_user_id_fkey" FOREIGN KEY ("resolved_by_user_id") REFERENCES "user"("id") ON DELETE SET NULL;--> statement-breakpoint
ALTER TABLE "notification_receipt" ADD CONSTRAINT "notification_receipt_notification_id_notification_id_fkey" FOREIGN KEY ("notification_id") REFERENCES "notification"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "notification_receipt" ADD CONSTRAINT "notification_receipt_user_id_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "user"("id") ON DELETE CASCADE;