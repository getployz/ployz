CREATE TABLE "deploy_asks" (
	"id" uuid,
	"organization_id" uuid,
	"environment_id" text NOT NULL,
	"asked_by_user_id" uuid,
	"credential_kind" text NOT NULL,
	"credential_id" text NOT NULL,
	"client" text NOT NULL,
	"via" text NOT NULL,
	"reason" text NOT NULL,
	"keys" jsonb NOT NULL,
	"upload" jsonb,
	"message" text,
	"after_number" integer,
	"settled" text,
	"settled_at" timestamp with time zone,
	"settled_by" text,
	"deployment_id" text,
	"deployment_number" integer,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "deploy_asks_pkey" PRIMARY KEY("organization_id","id"),
	CONSTRAINT "deploy_asks_reason_check" CHECK ("reason" in ('remote','ask_first','destructive','signature')),
	CONSTRAINT "deploy_asks_settled_check" CHECK ("settled" is null or "settled" in ('deployed','discarded','replaced')),
	CONSTRAINT "deploy_asks_settled_at_check" CHECK (("settled" is null) = ("settled_at" is null)),
	CONSTRAINT "deploy_asks_keys_check" CHECK (jsonb_typeof("keys") = 'array')
);
--> statement-breakpoint
CREATE INDEX "deploy_asks_waiting_idx" ON "deploy_asks" ("organization_id","environment_id") WHERE "settled" is null;--> statement-breakpoint
CREATE INDEX "deploy_asks_created_idx" ON "deploy_asks" ("organization_id","created_at" DESC NULLS LAST);--> statement-breakpoint
CREATE INDEX "deploy_asks_settled_idx" ON "deploy_asks" ("organization_id","settled_at" DESC NULLS LAST);--> statement-breakpoint
ALTER TABLE "deploy_asks" ADD CONSTRAINT "deploy_asks_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "deploy_asks" ADD CONSTRAINT "deploy_asks_asked_by_user_id_user_id_fkey" FOREIGN KEY ("asked_by_user_id") REFERENCES "user"("id") ON DELETE CASCADE;--> statement-breakpoint
DELETE FROM "operation_proposals" WHERE jsonb_typeof("steps") = 'array' AND "steps"->0->>'verb' = 'deploy';
