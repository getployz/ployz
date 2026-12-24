CREATE TABLE "branch_ship" (
	"organization_id" uuid,
	"repository_id" bigint,
	"branch" text,
	"services" jsonb NOT NULL,
	"asked_key" text,
	"asked_at" timestamp with time zone,
	"drive_key" text,
	"commit" text,
	"started_at" timestamp with time zone,
	"ended_at" timestamp with time zone,
	"ends" jsonb,
	CONSTRAINT "branch_ship_pkey" PRIMARY KEY("organization_id","repository_id","branch")
);
--> statement-breakpoint
ALTER TABLE "branch_ship" ADD CONSTRAINT "branch_ship_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;