CREATE TABLE "service_pick" (
	"organization_id" uuid,
	"namespace" text,
	"service" text,
	"picked_at" timestamp with time zone NOT NULL,
	CONSTRAINT "service_pick_pkey" PRIMARY KEY("organization_id","namespace","service")
);
--> statement-breakpoint
ALTER TABLE "branch_ship" ADD COLUMN "asked_services" jsonb DEFAULT '[]' NOT NULL;--> statement-breakpoint
ALTER TABLE "service_pick" ADD CONSTRAINT "service_pick_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;